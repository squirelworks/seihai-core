# NPC script fixtures

These `.txt` packs are original, synthetic NPC scripts written for seihai-core
parser and GS1→GS2 stress coverage. They exercise language features (events,
control flow, strings, images, binary-recovered multi-record levels, and
common commands) without shipping third-party community content.

Optional local corpus: set `SEIHAI_NPC_SCRIPTS_DIR` to a private directory of
the same pack format to include extra real scripts when running
`script_stress`. If unset, that step is skipped.
