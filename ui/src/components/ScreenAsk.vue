<script setup lang="ts">
/**
 * ARIA asks to see the screen. Asked every time, never remembered.
 *
 * ARIA's own card, like the secret form, and above the input rather than on a
 * session's card: the main agent asks, and no session is behind it. Like any
 * request it does not expire; STOP refuses it.
 */
import { ref } from "vue";

import { screenAnswer } from "../lib/bridge";
import { tr } from "../lib/i18n";
import { store } from "../lib/store";

const props = defineProps<{ id: string }>();
const busy = ref(false);

async function answer(allowed: boolean) {
  if (busy.value) return;
  busy.value = true;
  try {
    await screenAnswer(props.id, allowed);
  } catch (e) {
    store.notice = String(e);
  } finally {
    busy.value = false;
  }
}
</script>

<template>
  <div class="ask ring" role="alertdialog" aria-labelledby="screen-ask-title">
    <div id="screen-ask-title" class="who">
      {{ tr({ fr: "ARIA demande à voir ton écran", en: "ARIA asks to see your screen" }) }}
    </div>
    <div class="note">
      {{
        tr({
          fr: "Une capture de l'écran où se trouve la souris, cette fois seulement. Les fenêtres d'ARIA s'effacent le temps de la prendre.",
          en: "A capture of the screen the mouse is on, this time only. ARIA's windows step aside while it is taken.",
        })
      }}
    </div>
    <div class="acts">
      <button type="button" class="mini go" :disabled="busy" @click="answer(true)">
        {{ tr({ fr: "Autoriser", en: "Allow" }) }}
      </button>
      <button type="button" class="mini" :disabled="busy" @click="answer(false)">
        {{ tr({ fr: "Refuser", en: "Refuse" }) }}
      </button>
    </div>
  </div>
</template>

<style scoped>
.ask {
  position: absolute;
  left: 50%;
  bottom: var(--bar-clear, 80px);
  transform: translateX(-50%);
  z-index: 7;
  width: min(420px, calc(100% - 60px));
  padding: 14px 16px;
  border-radius: var(--r-lg);
  background: rgba(8, 14, 24, 0.82);
  backdrop-filter: blur(10px);
  box-shadow: var(--glow-soft);
  display: grid;
  gap: 8px;
}
.who {
  color: var(--text);
  font-family: var(--font-hud);
  font-size: 15px;
}
.note {
  color: var(--dim);
  font-size: 12.5px;
  line-height: 1.45;
}
.acts {
  display: flex;
  gap: 8px;
  justify-content: flex-end;
}
.mini {
  background: transparent;
  border: 1px solid var(--line);
  border-radius: var(--r-sm);
  color: var(--dim);
  font-family: var(--font-mono);
  font-size: 11px;
  letter-spacing: 0.1em;
  padding: 5px 10px;
  cursor: pointer;
}
.mini:disabled {
  opacity: 0.45;
  cursor: default;
}
.mini.go {
  color: var(--cyan);
  border-color: rgba(64, 220, 255, 0.4);
}
.mini:focus-visible {
  outline: 2px solid var(--focus);
  outline-offset: 2px;
}
</style>
