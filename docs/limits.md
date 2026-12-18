# Known limits

- The recording is rendered at its original cell size, cropped to the top-left of the host terminal. Frames are not scaled and there is no scrolling.
- The last host terminal row is reserved for the bottom bar.
- Only asciicast v3 files are accepted.
- The virtual terminal keeps no scrollback; only the visible screen and terminal state are reconstructed.
- Undo and redo store full event sequence clones, with no history size limit.
- Playback is fixed at 1x on the original timeline; there is no independent or gap-linked speed control.
- The gap ladder has six fixed levels from `10ms` (`0.01s`) to `1d` (`86400000ms`); count prefixes move multiple ladder steps at once.
- Days in time displays are fixed 24-hour durations (`1d = 24h = 86400s`) with no calendar dates, daylight saving, months, or years; durations of 30 or more days show as integer days.
- Time display omits zero units and shows seconds with three decimals when the seconds component is non-zero or no larger unit exists; zero duration displays as `0.000s`.
- Editing is keyboard-only; there is no mouse support.
- Search is literal, case-sensitive, and non-wrapping across the timeline; it does not support regular expressions, ignorecase/smartcase, or match highlighting. Patterns match logical lines across soft wraps but not across hard newlines.
- Search runs synchronously and cannot be cancelled midway through a long scan. Visual mode does not bind search or history verbs.
- Count prefixes saturate at `u32::MAX`; commands accept non-negative decimal counts with the same saturation.
- Cutting writes only to memory until `:w` or `:wq` is used.
- The curl installer supports Linux x86_64 and macOS x86_64/arm64. Windows archives are available on the releases page.
- There is no crates.io package; releases are distributed through the curl installer and GitHub Release archives.
