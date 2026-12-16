# Claude Code features Claude Deck could surface

Research note for planning. Checked against Claude Code **2.1.348** (the installed
version), the [CHANGELOG](https://github.com/anthropics/claude-code/blob/main/CHANGELOG.md)
and the docs at <https://code.claude.com/docs/en/> (`hooks`, `tools-reference`,
`sub-agents`, `agent-teams`, `interactive-mode`, `statusline`, `commands`,
`agent-sdk/typescript`). Version numbers are from the changelog. Transcript
shapes were checked against real transcripts, looking only at structure.

## Background and parallel work (used by the "Running" strip)

| Thing | How it starts | How it ends | Since |
|---|---|---|---|
| Background shell | `Bash{run_in_background:true}` → result `toolUseResult.backgroundTaskId` (+ `backgroundOutputPath`). A foreground command also moves to the background on Ctrl+B or when it hits its timeout; the result then has `backgroundTaskId`, and sometimes `timedOutAfterMs`. | `<task-notification>` with `<status>completed\|failed\|killed\|stopped</status>` and a summary that has `exit code N`; `TaskStop{task_id}` (older: `KillShell`/`KillBash{shell_id}`); `TaskOutput` results (removed in 2.1.277). | Ctrl+B 1.0.71; TaskStop rename: version not in changelog |
| Subagent | `Agent` (older name `Task`) `{description, subagent_type, run_in_background, model, effort, name, isolation}`. A background agent returns `status:"async_launched"` with `agentId` and `outputFile`; a foreground one returns `status:"completed"` with `totalToolUseCount` and `totalDurationMs`. | Foreground: its tool_result. Background: `<task-notification>` with `<usage><tool_uses>`. | Background agents 2.0.60; agents run in the background by default 2.1.232 |
| Subagent's steps | `~/.claude/projects/<cwd>/<session>/subagents/agent-<agentId>.jsonl` + `agent-<agentId>.meta.json` `{agentType, description}`. A foreground agent's id is unknown until it ends, so Deck matches it by the description in its meta.json. | — | — |
| Monitor | `Monitor{command\|ws, description, timeout_ms}` → `{taskId, timeoutMs, persistent}`. Each event arrives as a `<task-notification>` with `<event>`. | Timeout, or a notification with a status | 2.1.98 |
| Wakeup / loop | `ScheduleWakeup{delaySeconds, reason, stop}` → `{scheduledFor (ms)}`; `/loop` | Passes `scheduledFor`, or `stop:true` | `/loop` 2.1.71, `stop` 2.1.202 |
| Cron | `CronCreate{cron, prompt, recurring, durable}` → `{id, humanSchedule, nextFireAt}`; system record `scheduled_task_fire{taskId}` when it fires | `CronDelete{id}`; session crons end with the process | — |
| Task status after compaction | attachment `task_status{taskId, taskType: local_bash\|local_agent, status, description, outputFilePath, shell{command,toolUseId}}` | — | — |

Notification format (seen in transcripts; the docs don't publish it): a user record
with `origin.kind = "task-notification"` (also queued first as a `queue-operation`
enqueue) containing `<task-id>`, `<tool-use-id>`, `<output-file>`, `<status>`,
`<summary>`, and for agents `<note>`, `<result>` and `<usage>`. Background shell output files are at
`/private/tmp/claude-<uid>/<encoded cwd>/<session>/tasks/<task-id>.output`. An agent's
`.output` file is a symlink to its subagent transcript.

**Hooks.** `SubagentStart` (2.0.43) and `SubagentStop` (`agent_id`, `agent_type`,
`agent_transcript_path`, `last_assistant_message`) exist. `Stop`/`SubagentStop`
also carry `background_tasks[]` (`id, type, status, description, command`) and
`session_crons[]` (2.1.145). No hook fires when a background shell or monitor
finishes. Deck therefore treats the transcript as the source of truth, and
uses the hook events it already installs (PostToolUse/Stop → `chat-state`) only
as a signal to look again sooner. New hooks were not needed.

**Used in this branch:** everything in the table above, plus the current
foreground tool (a pending `tool_use` without a result).

## Other features worth surfacing (not used yet)

- **`background_tasks` on Stop hooks** (2.1.145): a full list of what is still
  running when a turn ends. It would let Deck show "Claude finished, but 2 shells
  still run" without parsing anything.
- **Agent teams / named agents**: `Agent{name}` and `SendMessage{to, message}`
  (teams 2.1.32, implicit team 2.1.178, cross-session `SendMessage`/`ListAgents`
  2.1.224). `TeammateIdle`, `TaskCreated` (2.1.84) and `TaskCompleted` (2.1.33) hooks.
- **Task list**: `TaskCreate{subject, activeForm}` and `TaskUpdate{taskId, status}`
  replace TodoWrite. A per-chat checklist could show it.
- **Session titles**: `ai-title` and `custom-title` transcript records; `--name`/`-n` (2.1.76);
  hooks can set `sessionTitle` (2.1.94). Automatic titles name the goal of the work (2.1.345).
- **Cost and context**: the `cost-state` transcript record (`totalCostUSD`,
  `totalLinesAdded`, …). The statusline JSON has `context_window.used_percentage`,
  `rate_limits.five_hour/seven_day` (2.1.80), `effort.level` and
  `prompt_cache` (2.1.251).
- **`claude agents`** (2.1.139) and `claude agents --json` (2.1.145): a list of
  live background sessions. `/background`, `/fork`. Notification types
  `agent_needs_input` and `agent_completed` (2.1.198).
- **PR link**: the `pr-link` transcript record (`prNumber`, `prUrl`); statusline `pr.*` (2.1.145).
- **Plan mode / permission mode**: `permission-mode` transcript records; `/plan` (2.1.72).
- **Worktrees**: `Agent{isolation:"worktree"}`, `EnterWorktree`/`ExitWorktree`
  (2.1.72), `WorktreeCreate`/`WorktreeRemove` hooks (2.1.50).
- **Rewind/checkpoints**: `/rewind` (Esc Esc); `file-history-snapshot` records.
- **Interrupt hook** (2.1.335: `source`, `reason`): a clean "user stopped
  Claude" signal, better than guessing from `idle_prompt`.
- **Remote Control** (2.1.251+) and the `PushNotification` tool (2.1.110).
- **Stream-JSON/SDK system messages** `task_started`, `task_progress`,
  `task_updated` and `background_tasks_changed` (2.1.203): the documented,
  machine-readable form of the strip's data. Only useful if Deck ever runs
  Claude headless.
