# meeting-invite

Schedule Outlook / Microsoft 365 meetings from the terminal. Pick people, see everyone's free/busy, and send the invite, either in a TUI or with one-shot commands.

## Install

With Homebrew (macOS):

```sh
brew install vitalybe/tap/meeting-invite
meeting-invite login                         # one-time sign-in (device code)
```

From source (requires [Rust](https://rustup.rs)):

```sh
./build.sh                                   # builds bin/meeting-invite
ln -s "$PWD/bin/meeting-invite" ~/bin/meeting-invite   # or anywhere on your PATH
meeting-invite login                         # one-time sign-in (device code)
```

The token is cached in `~/.cache/meeting-invite/`.

## TUI

Run `meeting-invite` with no arguments.

| Key | Action |
|-----|--------|
| `t` | add people (type a name or email, Enter to add) |
| `x` | remove the last person |
| `s` | edit the subject (Tab completes a suggestion) |
| `d` | edit the description |
| `r` | set recurrence |
| `v` | toggle the Teams link |
| `p` | room booking on/off (off by default). The first time it opens a setup modal; after that it toggles with your remembered choice. The room is picked when you send |
| `R` | choose a specific room for the selected slot (free rooms first, busy ones last). "Automatic (best fit)" goes back to the default. A chosen room stays chosen as you move the slot and shows a warning when it is busy |
| `P` | room setup modal. Location tab: up/down selects, left/right switches between building and preferred floor (tried first, others still used). Rooms tab: up/down selects, Space excludes or includes a room. Tab switches tabs, Enter confirms, Esc cancels |
| arrows | move the time slot |
| `+` / `-` | longer / shorter meeting |
| `S` | send the invite |
| `q` | quit |

## Commands

```sh
# who is this? (best match first)
meeting-invite resolve "alice"

# is someone free?
meeting-invite availability --name alice --start-time "2026-12-08 10:00" --end-time "2026-12-08 12:00"

# best mutually-free slots (Sun-Thu, you are always included)
meeting-invite free-slots --attendees alice,bob --duration 30 --days 5 --top 3

# create the meeting and send invites (preview first with --dry-run)
meeting-invite schedule --title "Sync" --start-time "2026-12-08 10:00" --duration 30 \
  --attendees alice,bob --dry-run

# open a prefilled Outlook Web draft instead (nothing is sent until you click Send)
meeting-invite compose --title "Sync" --start-time "2026-12-08 10:00" --attendees alice
```

`schedule` also takes `--location`, `--body` / `--body-file`, `--repeat daily|weekly|biweekly|monthly` with `--count` or `--until` (without either, the series ends 6 months minus a day out, since Outlook rejects longer ones), `--no-teams`, and `--json`. Run `meeting-invite <command> --help` for all options.

Names are fuzzy-matched. If one matches several people, the command exits with code 2 and lists them; retry with an email.

## Configuration

| Variable | Purpose |
|----------|---------|
| `OUTLOOK_CALENDAR_TENANT_ID` | Entra tenant (defaults to the built-in one) |
| `OUTLOOK_CALENDAR_CLIENT_ID` | app registration (defaults to the built-in one) |

The building, floor and excluded rooms chosen in the room setup are remembered in `~/.config/meeting-invite/config.json`.

Room buildings and floors come from Graph. Where the tenant leaves them unset, `src/rooms.json` (keyed by Graph room id) fills them in and wins over Graph's value. Edit it and rebuild when rooms change.
