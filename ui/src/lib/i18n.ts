/**
 * The language the screen is written in — ARIA's one language setting,
 * `voice.language`, the same that decides what she hears and says.
 *
 * Every text is written in place, in every language, as `tr({ fr, en })`:
 * the type requires each language, so adding one to {@link Lang} fails the
 * type check at every text still missing it — the rule `aria_core::tr!` keeps
 * on the Rust side. `tr` reads a ref, so a template or a `computed` that calls
 * it is redrawn when the language changes; a constant computed once at module
 * load is not, which is why the labels below are functions.
 */
import { ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type Lang = "fr" | "en";

/** One text, in every language. */
export type Texts = Record<Lang, string>;

/** The languages ARIA speaks, in their own words. As `aria_core::lang::Lang`. */
export const LANGUAGES: { tag: Lang; name: string }[] = [
  { tag: "fr", name: "Français" },
  { tag: "en", name: "English" },
];

export const lang = ref<Lang>("fr");

/** The language of a tag — `fr`, `en-GB` — or French, as the core reads it. */
export function langOf(tag: string | null | undefined): Lang {
  return (tag ?? "").trim().toLowerCase().split(/[-_]/)[0] === "en" ? "en" : "fr";
}

export function setLang(tag: string | null | undefined): void {
  lang.value = langOf(tag);
  document.documentElement.lang = lang.value;
}

/** The text in the screen's language. */
export function tr(texts: Texts): string {
  return texts[lang.value];
}

/** The locale for numbers and dates. */
export function locale(): string {
  return lang.value === "en" ? "en-GB" : "fr-FR";
}

/**
 * Read the language once, then follow it: the core says `language` whenever
 * the setting changes, so both windows switch together. Without the core
 * (Vite alone) the screen stays French.
 */
export function followLanguage(): void {
  invoke<{ voice: { language: string } }>("get_config").then(
    (config) => setLang(config.voice.language),
    () => {},
  );
  listen<string>("language", (event) => setLang(event.payload)).catch(() => {});
}
