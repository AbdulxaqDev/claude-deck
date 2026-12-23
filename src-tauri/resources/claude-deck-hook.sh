#!/bin/sh
# claude-deck-hook - Claude Code hook helper for Claude Deck.
#
# Usage (from the "hooks" section of ~/.claude/settings.json):
#   claude-deck-hook <state>     state: running | waiting | done | idle | clear | notification
#   claude-deck-hook permission  PermissionRequest: ask the app; prints its decision
#                                (nothing = answer in the terminal as usual)
#   claude-deck-hook statusline  status line: report model/effort/limits, then run
#                                the user's own status line ($CLAUDE_DECK_USER_STATUSLINE)
#   claude-deck-hook [auto]      derive the state from the hook JSON on stdin
#                                (hook_event_name / notification_type)
#
# Inside a Claude Deck chat, CLAUDE_DECK_SOCK and CLAUDE_DECK_CHAT are set and
# the helper sends "<chat id> <state>" to the app's unix socket. Anywhere else it
# does nothing. Apart from "permission" it never prints or blocks; it always exits 0.

# Hooks run in the project folder: only system tools, never a project's own `nc` or `grep`.
deck_user_path=$PATH
PATH=/usr/bin:/bin; export PATH

# Status line (set by Deck with --settings for its own chats): tell Deck the model,
# effort and usage limits, then show the user's own status line exactly as before.
if [ "$1" = statusline ]; then
  payload=$(head -c 65536)
  if [ -n "$CLAUDE_DECK_CHAT" ] && [ -S "$CLAUDE_DECK_SOCK" ]; then
    flat=$(printf '%s' "$payload" | tr -d '\n')
    obj() { printf '%s' "$flat" | grep -oE "\"$1\"[[:space:]]*:[[:space:]]*\{[^{}]*\}" | head -n 1; }
    num() { printf '%s' "$1" | grep -oE "\"$2\"[[:space:]]*:[[:space:]]*[0-9]+(\.[0-9]+)?" | head -n 1 | sed 's/.*:[[:space:]]*//'; }
    str() { printf '%s' "$1" | grep -oE "\"$2\"[[:space:]]*:[[:space:]]*\"[A-Za-z0-9._-]{1,64}\"" | head -n 1 | sed 's/.*"\([^"]*\)"$/\1/'; }
    five=$(obj five_hour); week=$(obj seven_day)
    line="$CLAUDE_DECK_CHAT usage"
    v=$(num "$five" used_percentage); [ -n "$v" ] && line="$line f=$v"
    v=$(num "$five" resets_at); [ -n "$v" ] && line="$line fr=${v%%.*}"
    v=$(num "$week" used_percentage); [ -n "$v" ] && line="$line w=$v"
    v=$(num "$week" resets_at); [ -n "$v" ] && line="$line wr=${v%%.*}"
    v=$(str "$(obj effort)" level); [ -n "$v" ] && line="$line e=$v"
    v=$(str "$(obj model)" id); [ -n "$v" ] && line="$line m=$v"
    ( printf '%s\n' "$line" | nc -U -w 1 "$CLAUDE_DECK_SOCK" ) </dev/null >/dev/null 2>&1 &
  fi
  if [ -n "$CLAUDE_DECK_USER_STATUSLINE" ]; then
    printf '%s' "$payload" | PATH="$deck_user_path" /bin/sh -c "$CLAUDE_DECK_USER_STATUSLINE"
    exit $?
  fi
  exit 0
fi

[ -n "$CLAUDE_DECK_SOCK" ] && [ -n "$CLAUDE_DECK_CHAT" ] || exit 0
[ -S "$CLAUDE_DECK_SOCK" ] || exit 0

field() { # field <json> <key>  -> FIRST string value of "key" (later ones may be tool input)
  printf '%s' "$1" | tr -d '\n' | grep -oE "\"$2\"[[:space:]]*:[[:space:]]*\"[A-Za-z_]*\"" | head -n 1 | sed 's/.*"\([A-Za-z_]*\)"$/\1/'
}

st="${1:-auto}"
if [ "$st" = permission ]; then
  ( printf '%s asking\n' "$CLAUDE_DECK_CHAT" | nc -U -w 1 "$CLAUDE_DECK_SOCK" ) </dev/null >/dev/null 2>&1 &
  [ -n "$CLAUDE_DECK_APP" ] && [ -x "$CLAUDE_DECK_APP" ] && [ -S "$CLAUDE_DECK_PERM_SOCK" ] || { cat >/dev/null 2>&1; exit 0; }
  "$CLAUDE_DECK_APP" --deck-permission-hook 2>/dev/null
  exit 0
fi
case "$st" in
  running)
    # A prompt the user submitted starts a turn; a finished tool only continues one.
    start=$(head -c 4096 2>/dev/null; cat >/dev/null 2>&1)
    [ "$(field "$start" hook_event_name)" = UserPromptSubmit ] && st=prompt ;;
  waiting|done|rest|idle|clear)
    cat >/dev/null 2>&1 ;;
  notification|auto)
    payload=$(cat 2>/dev/null)
    if [ "$st" = auto ]; then
      case "$(field "$payload" hook_event_name)" in
        UserPromptSubmit) st=prompt ;;
        PreToolUse|PostToolUse) st=running ;;
        Stop) st=done ;;
        SessionStart) st=idle ;;
        SessionEnd) st=clear ;;
        Notification) st=notification ;;
        *) exit 0 ;;
      esac
    fi
    if [ "$st" = notification ]; then
      case "$(field "$payload" notification_type)" in
        idle_prompt) st=rest ;; # waiting for input, but maybe interrupted
        permission_prompt|elicitation_dialog|"") st=waiting ;;
        *) exit 0 ;;
      esac
    fi ;;
  *) exit 0 ;;
esac

( printf '%s %s\n' "$CLAUDE_DECK_CHAT" "$st" | nc -U -w 1 "$CLAUDE_DECK_SOCK" ) </dev/null >/dev/null 2>&1 &
exit 0
