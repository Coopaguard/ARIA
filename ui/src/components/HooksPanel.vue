<script setup lang="ts">
/**
 * The hooks tab: what watches on the user's behalf, and what it last found.
 *
 * Read from the core, never kept: `hooks.changed` bumps a counter and the list
 * is read again, because the folder is the truth and the user edits it. That
 * includes a trial in progress: the run waiting for a verdict is on the row.
 *
 * A trial is the validation (2026-11-28): one run, the user says whether it is
 * what they expected, then the next run, judged the same way. Two « c'est bon »
 * and the hook runs on its own.
 *
 * A hook **modified since it was validated** stands out until it is dealt
 * with: it is suspended, and the only way back is a new trial.
 *
 * A `webhook` hook is fed by another program (2026-11-29): the tab shows its
 * address and makes its key, shown once, never again. Its trial is its first
 * two posts, judged here like a script's runs.
 */
import { computed, onMounted, ref, watch } from "vue";

import {
  hookAskSecret,
  hookDelete,
  hookHandedKeys,
  hookKeyCreate,
  hookKeyRevoke,
  hookRunNow,
  hookSetEnabled,
  hookTrialAnswer,
  hookTrialStep,
  hookWebhookCreate,
  hooksList,
} from "../lib/bridge";
import type { HookResult, HookRow, HookStatus } from "../lib/contract";
import { lang, locale, tr } from "../lib/i18n";
import { store } from "../lib/store";
import SecretPrompt from "./SecretPrompt.vue";

const rows = ref<HookRow[]>([]);
const open = ref<string | null>(null);
/** The hook whose run is in progress. */
const running = ref<string | null>(null);
const problem = ref<string | null>(null);
/** What the last trial ended on, per hook, until the next one starts. */
const outcome = ref<Record<string, string>>({});
/** A delete waits for a second click. */
const deleting = ref<string | null>(null);
/** A key just made, shown until the tab is left: the core keeps only its hash. */
const fresh = ref<{ id: string; key: string } | null>(null);
const copied = ref(false);

async function makeKey(row: HookRow) {
  await act(async () => {
    fresh.value = { id: row.id, key: await hookKeyCreate(row.id) };
    copied.value = false;
  });
}

/** The form that makes a webhook for a program the user writes. */
const making = ref(false);
const title = ref("");

async function makeWebhook() {
  const name = title.value.trim();
  if (!name) return;
  await act(async () => {
    const made = await hookWebhookCreate(name);
    fresh.value = { id: made.id, key: made.key };
    copied.value = false;
    open.value = made.id;
    making.value = false;
    title.value = "";
  });
}

async function revokeKey(row: HookRow) {
  if (fresh.value?.id === row.id) fresh.value = null;
  await act(() => hookKeyRevoke(row.id));
}

async function copy(text: string) {
  await navigator.clipboard.writeText(text);
  copied.value = true;
}

async function refresh() {
  rows.value = await hooksList();
}

/** A webhook a session made: its key, kept by the core for this tab only. */
async function takeHanded() {
  const handed = await hookHandedKeys();
  const last = handed[handed.length - 1];
  if (!last) return;
  fresh.value = { id: last.id, key: last.key };
  copied.value = false;
  open.value = last.id;
  await refresh();
}

onMounted(async () => {
  await refresh();
  await takeHanded();
});
watch(() => store.hooksVersion, refresh);
watch(() => store.webhookHanded, takeHanded);

function status(s: HookStatus): string {
  const texts: Record<HookStatus, [string, string]> = {
    new: ["à essayer", "to try"],
    active: ["actif", "active"],
    off: ["coupé", "off"],
    failing: ["en échec", "failing"],
    modified: ["modifié — suspendu", "changed — suspended"],
    broken: ["illisible", "unreadable"],
  };
  const [fr, en] = texts[s];
  return tr({ fr, en });
}

/** Sorted so what needs the user comes first. */
const sorted = computed(() => {
  const weight: Record<HookStatus, number> = {
    modified: 0,
    failing: 1,
    broken: 2,
    new: 3,
    active: 4,
    off: 5,
  };
  return [...rows.value].sort(
    (a, b) =>
      Number(!!b.awaiting) - Number(!!a.awaiting) ||
      weight[a.status] - weight[b.status] ||
      a.name.localeCompare(b.name),
  );
});

function every(secs: number | null): string {
  if (!secs) return "";
  const en = lang.value === "en";
  if (secs % 86_400 === 0) {
    const n = secs / 86_400;
    if (en) return n === 1 ? "every day" : `every ${n} days`;
    return n === 1 ? "tous les jours" : `tous les ${n} jours`;
  }
  if (secs % 3600 === 0) {
    const n = secs / 3600;
    if (en) return n === 1 ? "every hour" : `every ${n} h`;
    return n === 1 ? "toutes les heures" : `toutes les ${n} h`;
  }
  if (secs % 60 === 0) {
    const n = secs / 60;
    if (en) return n === 1 ? "every minute" : `every ${n} min`;
    return n === 1 ? "toutes les minutes" : `toutes les ${n} min`;
  }
  return en ? `every ${secs} s` : `toutes les ${secs} s`;
}

function when(iso: string | null): string {
  if (!iso) return "—";
  const at = new Date(iso);
  if (Number.isNaN(at.getTime())) return "—";
  const time = at.toLocaleTimeString(locale(), { hour: "2-digit", minute: "2-digit" });
  const today = new Date().toDateString() === at.toDateString();
  return today ? time : `${at.toLocaleDateString(locale(), { day: "numeric", month: "short" })} ${time}`;
}

function record(r: HookResult): string {
  if (r.result === "nothing") return tr({ fr: "rien de nouveau", en: "nothing new" });
  if (r.result === "event") return r.say || r.why;
  return r.message;
}

async function act(what: () => Promise<void>) {
  problem.value = null;
  try {
    await what();
  } catch (e) {
    problem.value = String(e);
  }
  await refresh();
}

/** One run of the trial; its result then waits on the row for a verdict. */
async function step(row: HookRow) {
  if (running.value) return;
  running.value = row.id;
  open.value = row.id;
  problem.value = null;
  const { [row.id]: _gone, ...rest } = outcome.value;
  outcome.value = rest;
  try {
    const ran = await hookTrialStep(row.id);
    if (ran.refused) outcome.value = { ...outcome.value, [row.id]: ran.refused };
  } catch (e) {
    problem.value = String(e);
  } finally {
    running.value = null;
    await refresh();
  }
}

/** The user's verdict on the run shown. Right, and a run is left: it starts. */
async function judge(row: HookRow, right: boolean) {
  problem.value = null;
  try {
    const next = await hookTrialAnswer(row.id, right);
    if (next === "run_again") {
      await step(row);
      return;
    }
    outcome.value = {
      ...outcome.value,
      [row.id]:
        next === "validated"
          ? tr({ fr: "Validé : il tourne seul désormais.", en: "Approved: it now runs on its own." })
          : tr({
              fr: "Essai arrêté. Dis à ARIA ce que tu attendais, elle corrigera le script.",
              en: "Trial stopped. Tell ARIA what you expected, she will fix the script.",
            }),
    };
  } catch (e) {
    problem.value = String(e);
  }
  await refresh();
}

/** One run out of rhythm; its result lands in the recent list. */
async function runNow(row: HookRow) {
  if (running.value) return;
  running.value = row.id;
  open.value = row.id;
  try {
    await act(() => hookRunNow(row.id));
  } finally {
    running.value = null;
  }
}

async function remove(row: HookRow) {
  if (deleting.value !== row.id) {
    deleting.value = row.id;
    return;
  }
  deleting.value = null;
  await act(() => hookDelete(row.id));
}

/** A trial is offered to a script that is not running as validated. A
 * webhook's trial is its first two posts. */
function triable(row: HookRow): boolean {
  return row.kind === "script" && ["new", "modified"].includes(row.status) && !row.awaiting;
}
</script>

<template>
  <div class="sec">
    <div class="muted small">
      {{ tr({ fr: "Des scripts qui surveillent pour toi et ne réveillent ARIA que s'il y a du nouveau. Demande-en un à voix haute : « préviens-moi quand… ». Ils vivent dans", en: "Scripts that watch for you and wake ARIA only when there is news. Ask for one aloud: « tell me when… ». They live in" }) }}
      <code>~/.aria/hooks</code>.
    </div>

    <div class="make">
      <button class="mini add" v-if="!making" :title="tr({ fr: 'Nouveau webhook', en: 'New webhook' })" @click="making = true">
        <span class="plus">+</span> {{ tr({ fr: "ajouter", en: "add" }) }}
      </button>
      <form v-else @submit.prevent="makeWebhook">
        <div class="note">
          {{ tr({ fr: "Pour un programme écrit hors d'ARIA (n8n, un script à toi) : un nom, et ARIA donne l'adresse et la clé où il enverra ses nouvelles.", en: "For a program written outside ARIA (n8n, a script of yours): a name, and ARIA gives the address and the key it will send its news to." }) }}
        </div>
        <input class="txt" v-model="title" maxlength="60" :placeholder="tr({ fr: 'Nom, par exemple Builds', en: 'Name, for example Builds' })" autofocus />
        <div class="acts">
          <button class="mini go" type="submit" :disabled="!title.trim()">{{ tr({ fr: "créer", en: "create" }) }}</button>
          <button class="mini" type="button" @click="making = false; title = ''">{{ tr({ fr: "annuler", en: "cancel" }) }}</button>
        </div>
      </form>
    </div>

    <SecretPrompt v-for="ask in store.secretAsks" :key="ask.id" :ask="ask" />

    <div class="err" v-if="problem">{{ problem }}</div>
    <div class="muted" v-if="!rows.length">{{ tr({ fr: "Aucun hook pour l'instant.", en: "No hook yet." }) }}</div>

    <div
      v-for="row in sorted"
      :key="row.id"
      class="hook"
      :class="[row.status, { expanded: open === row.id }]"
    >
      <button class="head" @click="open = open === row.id ? null : row.id">
        <span class="t">{{ row.name }}</span>
        <span class="meta">
          <span class="st">{{ status(row.status) }}</span>
          <span class="dot" v-if="row.every_secs">·</span>
          <span v-if="row.every_secs">{{ every(row.every_secs) }}</span>
          <span class="dot" v-if="row.kind === 'webhook'">·</span>
          <span v-if="row.kind === 'webhook'">webhook</span>
          <span class="dot" v-if="row.waiting">·</span>
          <span class="wait" v-if="row.waiting">{{ row.waiting }} {{ tr({ fr: "en attente", en: "waiting" }) }}</span>
        </span>
      </button>

      <div class="why" v-if="row.kind === 'webhook' && !row.key">
        {{ tr({ fr: "Il attend une clé : crée-la ci-dessous, puis donne-la avec l'adresse au programme qui enverra ses nouvelles.", en: "It waits for a key: create it below, then give it with the address to the program that will send its news." }) }}
      </div>
      <div class="why" v-else-if="row.kind === 'webhook' && row.status === 'new' && !row.awaiting">
        {{ tr({ fr: "Ses deux premiers envois sont son essai : affichés ici sans être dits, tu juges chacun.", en: "Its first two posts are its trial: shown here without being spoken, you judge each." }) }}
      </div>
      <div class="why" v-else-if="row.status === 'modified'">
        {{ tr({ fr: "Son script a changé depuis que tu l'as validé : il ne tourne plus. Essaie-le : deux passages, et tu juges chacun.", en: "Its script changed since you approved it: it no longer runs. Try it: two runs, and you judge each." }) }}
      </div>
      <div class="why" v-else-if="row.status === 'failing'">
        {{ tr({ fr: "Coupé après trois échecs de suite. Le dernier est ci-dessous ; réactive-le une fois réglé.", en: "Turned off after three failures in a row. The last is below; turn it back on once fixed." }) }}
      </div>
      <div class="why" v-else-if="row.problem">{{ row.problem }}</div>

      <div class="body" v-if="open === row.id">
        <div class="line">
          <span class="k">{{ tr({ fr: "dernier passage", en: "last run" }) }}</span><span>{{ when(row.last_run) }}</span>
        </div>
        <div class="line" v-if="row.next_run">
          <span class="k">{{ tr({ fr: "prochain", en: "next" }) }}</span><span>{{ when(row.next_run) }}</span>
        </div>

        <template v-if="row.kind === 'webhook'">
          <div class="line">
            <span class="k">{{ tr({ fr: "adresse", en: "address" }) }}</span>
            <span class="mono" v-if="row.url">{{ row.url }}</span>
            <span class="missing" v-else>{{ tr({ fr: "l'entrée des hooks n'est pas ouverte", en: "the hooks inlet is not open" }) }}</span>
            <button class="mini inline" v-if="row.url" @click="copy(row.url)">{{ tr({ fr: "copier", en: "copy" }) }}</button>
          </div>
          <div class="line">
            <span class="k">{{ tr({ fr: "clé", en: "key" }) }}</span>
            <span :class="row.key ? 'stored' : 'missing'">
              {{ row.key ? tr({ fr: "créée", en: "created" }) : tr({ fr: "aucune", en: "none" }) }}
            </span>
            <button class="mini inline" @click="makeKey(row)">
              {{ row.key ? tr({ fr: "renouveler", en: "renew" }) : tr({ fr: "créer", en: "create" }) }}
            </button>
            <button class="mini" v-if="row.key" @click="revokeKey(row)">{{ tr({ fr: "révoquer", en: "revoke" }) }}</button>
          </div>
          <div class="fresh" v-if="fresh && fresh.id === row.id">
            <div class="note">
              {{ tr({ fr: "À recopier maintenant dans l'autre programme, en-tête", en: "Copy it now into the other program, header" }) }}
              <code>Authorization: Bearer …</code>
              {{ tr({ fr: ": elle ne sera plus affichée.", en: ": it will not be shown again." }) }}
            </div>
            <div class="line">
              <span class="mono key">{{ fresh.key }}</span>
              <button class="mini inline" @click="copy(fresh.key)">{{ copied ? tr({ fr: "copiée", en: "copied" }) : tr({ fr: "copier", en: "copy" }) }}</button>
            </div>
          </div>
        </template>

        <div class="line" v-for="key in row.secrets" :key="key.name">
          <span class="k">secret {{ key.name }}</span>
          <span :class="key.stored ? 'stored' : 'missing'">
            {{ key.stored ? tr({ fr: "enregistré", en: "saved" }) : tr({ fr: "à saisir", en: "to enter" }) }}
          </span>
          <button
            class="mini inline"
            :disabled="store.secretAsks.some((a) => a.hook === row.id && a.name === key.name)"
            @click="act(() => hookAskSecret(row.id, key.name))"
          >
            {{ key.stored ? tr({ fr: "remplacer", en: "replace" }) : tr({ fr: "saisir", en: "enter" }) }}
          </button>
        </div>

        <ul class="recent" v-if="row.recent.length">
          <li v-for="(r, i) in row.recent" :key="i" :class="r.result">
            <span class="at">{{ when(r.at) }}</span>
            <span class="r">{{ record(r) }}</span>
          </li>
        </ul>

        <div class="trial" v-if="row.awaiting">
          <div class="line">
            <span class="k">{{ tr({ fr: "essai", en: "trial" }) }} {{ row.awaiting.number }}/2</span>
            <span>{{ record(row.awaiting) }}</span>
          </div>
          <div class="note">{{ tr({ fr: "Est-ce le résultat attendu ?", en: "Is this the result you expected?" }) }}</div>
          <div class="acts">
            <button class="mini go" :disabled="running !== null" @click="judge(row, true)">{{ tr({ fr: "c'est bon", en: "it's right" }) }}</button>
            <button class="mini" :disabled="running !== null" @click="judge(row, false)">{{ tr({ fr: "à corriger", en: "needs fixing" }) }}</button>
          </div>
        </div>
        <div class="trial" v-else-if="running === row.id">
          <div class="note">{{ tr({ fr: "Passage en cours…", en: "Running…" }) }}</div>
        </div>
        <div class="trial" v-else-if="outcome[row.id]">
          <div class="note">{{ outcome[row.id] }}</div>
        </div>

        <div class="acts">
          <button
            class="mini"
            v-if="triable(row)"
            :disabled="running !== null"
            @click="step(row)"
          >
            {{ tr({ fr: "essayer", en: "try" }) }}
          </button>
          <button
            class="mini"
            v-if="row.status === 'active' && row.kind === 'script'"
            :disabled="running !== null"
            @click="runNow(row)"
          >
            {{ tr({ fr: "lancer maintenant", en: "run now" }) }}
          </button>
          <button class="mini" v-if="row.status === 'active'" @click="act(() => hookSetEnabled(row.id, false))">
            {{ tr({ fr: "couper", en: "turn off" }) }}
          </button>
          <button
            class="mini"
            v-if="row.status === 'off' || row.status === 'failing'"
            @click="act(() => hookSetEnabled(row.id, true))"
          >
            {{ tr({ fr: "réactiver", en: "turn on" }) }}
          </button>
          <button class="mini danger" @click="remove(row)">
            {{
              deleting === row.id
                ? tr({ fr: "confirmer la suppression", en: "confirm deletion" })
                : tr({ fr: "supprimer", en: "delete" })
            }}
          </button>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.sec {
  padding: 16px 14px 4px;
}

.muted.small {
  font-size: 11.5px;
  margin-bottom: 10px;
}

code {
  font-family: var(--font-mono);
  font-size: 11px;
}

.make {
  margin-bottom: 10px;
}

.make .add {
  display: inline-flex;
  align-items: center;
  gap: 5px;
}

.make .add .plus {
  font-size: 14px;
  line-height: 1;
  color: var(--cyan);
}

.make .note {
  color: var(--text);
  font-size: 11.5px;
  margin-bottom: 6px;
  overflow-wrap: anywhere;
}

.make .txt {
  width: 100%;
  box-sizing: border-box;
  background: rgba(8, 14, 24, 0.5);
  border: 1px solid var(--line);
  border-radius: var(--r-sm);
  color: var(--chrome);
  font-size: 12px;
  padding: 5px 7px;
}

.err {
  color: #ff8d7a;
  font-size: 11.5px;
  margin: 6px 0 8px;
  overflow-wrap: anywhere;
}

.hook {
  border: 1px solid var(--line);
  border-radius: var(--r-sm);
  background: rgba(8, 14, 24, 0.5);
  margin-bottom: 7px;
}

/* What needs the user stands out until it is dealt with. */
.hook.modified,
.hook.failing {
  border-color: rgba(255, 141, 122, 0.55);
}

.hook .head {
  display: flex;
  flex-direction: column;
  gap: 3px;
  width: 100%;
  text-align: left;
  background: transparent;
  border: 0;
  padding: 8px 10px 6px;
  cursor: pointer;
}

.hook .t {
  color: var(--chrome);
  font-family: var(--font-hud);
  font-size: 13.5px;
  line-height: 1.25;
  overflow-wrap: anywhere;
}

.hook .meta {
  display: flex;
  flex-wrap: wrap;
  gap: 5px;
  color: var(--dim);
  font-family: var(--font-mono);
  font-size: 11px;
}

.hook .dot {
  opacity: 0.5;
}

.hook.active .st {
  color: var(--cyan);
}

.hook.modified .st,
.hook.failing .st,
.hook.broken .st {
  color: #ff8d7a;
}

.hook .wait {
  color: var(--chrome);
}

.why {
  padding: 0 10px 8px;
  font-size: 11.5px;
  color: var(--text);
  overflow-wrap: anywhere;
}

.body {
  border-top: 1px solid var(--line);
  padding: 8px 10px;
}

.line {
  display: flex;
  gap: 8px;
  font-size: 11.5px;
  padding: 2px 0;
  overflow-wrap: anywhere;
}

.line .k {
  flex: 0 0 96px;
  color: var(--dim);
  font-family: var(--font-mono);
  font-size: 11px;
}

.line .stored {
  color: var(--cyan);
}

.line .missing {
  color: #ff8d7a;
}

.mono {
  font-family: var(--font-mono);
  font-size: 11px;
}

.fresh {
  margin: 6px 0;
  padding: 6px 8px;
  border: 1px solid rgba(64, 220, 255, 0.4);
  border-radius: var(--r-sm);
}

.fresh .note {
  color: var(--text);
  font-size: 11.5px;
  margin-bottom: 4px;
}

.fresh .key {
  color: var(--cyan);
  overflow-wrap: anywhere;
}

.mini.inline {
  margin-left: auto;
  padding: 1px 6px;
}

.recent {
  list-style: none;
  margin: 6px 0 0;
  padding: 0;
}

.recent li {
  display: flex;
  gap: 8px;
  font-size: 11.5px;
  padding: 2px 0;
}

.recent .at {
  flex: 0 0 96px;
  color: var(--dim);
  font-family: var(--font-mono);
  font-size: 11px;
}

.recent .r {
  overflow-wrap: anywhere;
}

.recent li.nothing .r {
  color: var(--dim);
}

.recent li.failed .r {
  color: #ff8d7a;
}

.trial .note {
  color: var(--dim);
  font-size: 11.5px;
  margin-top: 4px;
  overflow-wrap: anywhere;
}

.trial {
  margin-top: 8px;
  padding-top: 6px;
  border-top: 1px dashed var(--line);
}

.acts {
  display: flex;
  flex-wrap: wrap;
  gap: 4px;
  margin-top: 8px;
}

.mini {
  background: transparent;
  border: 1px solid var(--line);
  border-radius: var(--r-sm);
  color: var(--dim);
  font-family: var(--font-mono);
  font-size: 11px;
  letter-spacing: 0.1em;
  padding: 3px 7px;
  cursor: pointer;
}

.mini:hover:not(:disabled) {
  color: var(--chrome);
  border-color: rgba(183, 164, 255, 0.4);
}

.mini:disabled {
  opacity: 0.45;
  cursor: default;
}

.mini.go {
  color: var(--cyan);
  border-color: rgba(64, 220, 255, 0.4);
}

.mini.danger:hover {
  color: #ff8d7a;
  border-color: rgba(255, 141, 122, 0.45);
}
</style>
