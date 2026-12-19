# Config

`asciinema-vim` reads an optional INI file for global preferences. Preferences are not stored in `.cast` files. The option registry is currently empty, but the file format and discovery order remain stable for future options.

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
```

- `#` starts a comment; blank lines are ignored.
- Only `[prefs]` is allowed.
- `key = value` is split at the last `=`; keys and values are trimmed.
- Duplicate keys, unknown sections, unknown keys, malformed lines, and invalid values are errors.
- Errors report `path:line: message` and exit non-zero.
- The config overlays built-in defaults, so omitted keys keep their defaults.

## Options

The option registry is currently empty. Any key in `[prefs]`, including previously documented keys, is rejected as `unknown option`.

## Runtime `:set`

`:set` changes the current session only and never writes back to the INI file. It does not modify the recording, current time, or undo stack.

```text
:set                                  query all options
:set <option>                         query one option
:set <option> <value>                 update one option
```

Queries and successful updates are shown as a temporary bottom-bar message until the next key press. Missing arguments, unknown options, and invalid values show `E: ...` and leave the current value unchanged. With the current empty option registry, querying or setting a named option reports `E: unknown option`.

Precedence is built-in defaults, then the INI file, then runtime `:set`.

## Completing `:set`

Command-line completion with hint popup generates `:set` candidates from the option registry. With the registry empty, `:set ` has no option candidates and the popup stays closed.
