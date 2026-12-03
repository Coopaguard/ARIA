<script setup lang="ts">
/**
 * One joined file: an icon, its name, and a cross while it waits.
 *
 * The same chip above the input and in the exchange, and the screen ARIA saw
 * is one of them like any other (asked for on 2026-11-29: « ni plus ni
 * moins »). Only the name is cut, never the cross: nothing important goes in
 * a truncated container.
 */
import type { Attachment } from "../lib/contract";
import { lang, tr } from "../lib/i18n";

defineProps<{ file: Attachment; removable?: boolean }>();
const emit = defineEmits<{ remove: [] }>();

function label(kind: Attachment["kind"]): string {
  switch (kind) {
    case "text":
      return tr({ fr: "texte, joint au message", en: "text, joined to the message" });
    case "image":
      return "image";
    case "document":
      return tr({ fr: "document PDF", en: "PDF document" });
    case "file":
      return tr({ fr: "fichier, envoyé par son chemin", en: "file, sent by its path" });
  }
}

function weight(size: number): string {
  const [b, k, m] = lang.value === "en" ? ["B", "KB", "MB"] : ["o", "Ko", "Mo"];
  if (size < 1024) return `${size} ${b}`;
  if (size < 1024 * 1024) return `${Math.round(size / 1024)} ${k}`;
  return `${(size / (1024 * 1024)).toFixed(1)} ${m}`;
}
</script>

<template>
  <span class="chip" :title="`${file.name} — ${label(file.kind)}, ${weight(file.size)}`">
    <svg class="icon" viewBox="0 0 24 24" aria-hidden="true">
      <template v-if="file.kind === 'image'">
        <rect x="3" y="5" width="18" height="14" rx="2" />
        <circle cx="9" cy="10" r="1.6" />
        <path d="M4 17l5-5 4 4 3-3 4 4" />
      </template>
      <template v-else>
        <path d="M6 3h8l4 4v14H6z" />
        <path d="M14 3v4h4" />
        <template v-if="file.kind === 'text'">
          <path d="M9 12h6M9 15h6M9 18h4" />
        </template>
        <text v-else-if="file.kind === 'document'" x="12" y="17.5" text-anchor="middle">PDF</text>
      </template>
    </svg>
    <span class="name">{{ file.name }}</span>
    <button
      v-if="removable"
      type="button"
      class="x"
      :aria-label="`Retirer ${file.name}`"
      @click="emit('remove')"
    >
      <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M7 7l10 10M17 7L7 17" /></svg>
    </button>
  </span>
</template>

<style scoped>
.chip {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  max-width: 240px;
  height: 26px;
  padding: 0 4px 0 8px;
  border-radius: 999px;
  background: rgba(8, 14, 24, 0.6);
  backdrop-filter: blur(8px);
  box-shadow: var(--glow-soft);
  color: var(--text);
  font-family: var(--font-hud);
  font-size: 12.5px;
}
.chip:not(:has(.x)) {
  padding-right: 10px;
}
.icon {
  width: 15px;
  height: 15px;
  flex: 0 0 auto;
  fill: none;
  stroke: var(--amber);
  stroke-width: 1.6;
  stroke-linecap: round;
  stroke-linejoin: round;
}
.icon text {
  fill: var(--amber);
  stroke: none;
  font-family: var(--font-mono);
  font-size: 6px;
  font-weight: 700;
}
.name {
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
}
.x {
  width: 20px;
  height: 20px;
  flex: 0 0 auto;
  display: grid;
  place-items: center;
  border: 0;
  border-radius: 50%;
  background: transparent;
  color: var(--dim);
  cursor: pointer;
  padding: 0;
}
.x svg {
  width: 12px;
  height: 12px;
  fill: none;
  stroke: currentColor;
  stroke-width: 2;
  stroke-linecap: round;
}
.x:hover {
  color: var(--err);
}
.x:focus-visible {
  outline: 2px solid var(--focus);
  outline-offset: 1px;
}
</style>
