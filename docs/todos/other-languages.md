# Other languages

French and English since 2026-12-02: one setting, `voice.language`, read through `aria_core::lang::Lang`.
Prompts and tool texts are English, with `Lang::directive` at the end; the ear's word lists hold both languages.

Left to do:

- **Measure French again**: the voice post's prompt went from French to English. Ignored tests `bridge` and
  `relay`, then a day of real use.
- **What the core shows**: errors, the microphone's verdict, permission cards, hook messages, download notices.
  The interface itself is translated (`tr` from `ui/src/lib/i18n.ts`); these strings arrive from the core already
  written. `tr!` where the user reads.
- **Spanish and Italian**: Parakeet and Smart Turn have them. Phonon has no Italian, and its Spanish is the
  multilingual model, gated and non-commercial: voices of our own, see [custom voices](custom-voices.md).
- **Chinese**: another ASR and another voice, sentence splitting on `。！？`, the wake word retrained.
