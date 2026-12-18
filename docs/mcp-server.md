# Open Skydive as an MCP server

Other agents on your Mac (Claude Code, Cursor, any MCP client) can give Open
Skydive tasks and see the screen. The running app does the work with its own
Screen Recording and Accessibility permissions; `open-skydive --mcp` is a small
stdio MCP server that passes requests to it over a Unix socket in the data
folder (`bridge.sock`, readable by your user only).

## Turn it on

1. In Open Skydive, open Settings › Behavior and turn on
   **Let other apps use Open Skydive (MCP)**. While it's off, every request is
   refused with a note saying so.
2. Add the server to your client. For Claude Code:

   ```sh
   claude mcp add open-skydive -- "/Applications/Open Skydive.app/Contents/MacOS/open-skydive" --mcp
   ```

## One agent at a time

`skydive_run_task` is refused while Open Skydive is in a live call with you,
since the task would reach the model as if you had said it. It is also refused
while another task is running, so two agents never type into the same screen.
The answer says which case it is; poll `skydive_status` and try again when
`working` is false. `skydive_stop` always goes through.

## Tools

| Tool | What it does |
|---|---|
| `skydive_run_task` | Start a task (`text`), as if typed in the bar. Returns at once. |
| `skydive_status` | Status (Idle, Thinking, Acting, Review…) and the latest 12 feed lines. |
| `skydive_stop` | Stop the current task. |
| `skydive_observe` | A screenshot of the main display (JPEG, 1280 wide). |
| `skydive_find` | Where a labelled control is in the front window (Accessibility), in screen points. |

The app must be running. Tasks go through the same guard as typed ones:
sending, deleting and paying still get the review countdown.
