# Config

`asciinema-vim` reads an optional INI file for global preferences. Preferences are not stored in `.cast` files.

## Discovery order

1. `--config <path>`: explicit file; missing file is an error.
2. `$ASCIINEMA_VIM_CONFIG`: explicit file from the environment; missing file is an error.
3. `$XDG_CONFIG_HOME/asciinema-vim/config.ini`, or `~/.config/asciinema-vim/config.ini` when `XDG_CONFIG_HOME` is unset.

A missing file at the default location is silently ignored. `--no-config` ignores all config sources and uses built-in defaults; combining `--no-config` with `--config` is an error.

The config is loaded before entering raw mode, so parse errors do not disturb the terminal.

## Command line helpers

```text
--config <path>       use an explicit config file
--no-config           ignore all config files
--print-config        print the full default config (including comments) and exit
--init-config [path]  write the default config to the default path or path and exit
--force               overwrite an existing file with --init-config
```

`--print-config` and `--init-config` do not require a `.cast` file. `--init-config` fails if the destination already exists unless `--force` is given.

## File format

```ini
# asciinema-vim config (only include keys you want to change)
[prefs]
smart_seek = true
smart_seek_margin = 0.001s
```

- `#` starts a comment; blank lines are ignored.
- Only `[prefs]` is allowed.
- `key = value` is split at the last `=`; keys and values are trimmed.
- Duplicate keys, unknown sections, unknown keys, malformed lines, and invalid values are errors.
- Errors report `path:line: message` and exit non-zero.
- The config overlays built-in defaults, so omitted keys keep their defaults.

## Options

| Option | Type | Default | Description |
| --- | --- | --- | --- |
| `smart_seek` | bool | `true` | Skip idle ranges without visible changes when seeking with `h`/`l`; accepts `true`/`false`/`on`/`off` |
| `smart_seek_margin` | duration | `0.001s` | Snap margin before a change point; accepts decimal seconds or `d`/`h`/`m`/`s`/`ms` composite durations; must round to at least `1ms` |

Durations are converted to integer milliseconds. Values that round to `0ms` are rejected.

## Runtime `:set`

`:set` changes the current session only and never writes back to the INI file. It does not modify the recording, current time, or undo stack.

```text
:set                                  query all options
:set smart_seek                       query one option
:set smart_seek off                   disable smart seek (also accepts false)
:set smart_seek on                    enable smart seek (also accepts true)
:set smart_seek_margin 0.001s         set the snap margin
```

Queries and successful updates are shown as a temporary bottom-bar message such as `smart_seek = off` until the next key press. Boolean values are displayed canonically as `on`/`off`. Missing arguments, unknown options, and invalid values show `E: ...` and leave the current value unchanged.

Precedence is built-in defaults, then the INI file, then runtime `:set`.

## Completing `:set`

Command-line completion with hint popup generates `:set` candidates from this option registry:

- After `:set `, the second token completes to all option names (`smart_seek`, `smart_seek_margin`).
- After a boolean option such as `:set smart_seek `, candidates are the canonical values `on` and `off`; `true`/`false` are still valid at execution but are not shown in the candidate list.
- After a duration option such as `:set smart_seek_margin `, there are no fixed candidates; the popup shows the duration syntax and current value, for example `smart_seek_margin = 0.001s  (duration, e.g. 0.001s)`.
- The popup detail line shows each option's type, current value, default, and constraints (duration must be at least `1ms`).
