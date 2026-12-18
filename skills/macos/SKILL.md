---
name: macos
description: Operate macOS itself quickly — launching and switching apps, windows and Spaces, Spotlight, System Settings, screenshots, keyboard shortcuts and common dialogs. Use when a task involves the Mac's own controls or when moving between apps.
---

# macOS

## Apps
- Launch or focus: `open_app "Name"` is fastest. Or Spotlight: `cmd+space`,
  type the name, `enter`.
- Switch: `cmd+tab` (hold cmd, tab to cycle); `` cmd+` `` cycles windows of
  the current app.
- Quit `cmd+q`, close window `cmd+w`, hide `cmd+h`, minimise `cmd+m`,
  new window `cmd+n`, preferences/settings of the current app `cmd+,`.
- Force quit dialog: `cmd+option+esc` — ask before force-quitting anything
  with unsaved work.

## Windows and Spaces
- Mission Control `ctrl+up`, app windows `ctrl+down`, switch Space
  `ctrl+left` / `ctrl+right`.
- Full screen toggle `ctrl+cmd+f`. On recent macOS, tile with the green
  button's menu (hover it) or Window ▸ Move & Resize.
- If an app seems missing, it may be on another Space or minimised: check
  with `cmd+tab` and Mission Control.

## Spotlight (also a calculator and converter)
- `cmd+space`, then type: an app, a file, `25*4.5`, `100 usd in eur`,
  `define serendipity`. Read the top result from the frame.

## System Settings
- `open_app "System Settings"`, then type in its search field (top left) —
  far faster than browsing. Examples: "Wi-Fi", "Bluetooth", "Display",
  "Night Shift", "Do Not Disturb"/"Focus", "Default browser",
  "Screen Recording", "Accessibility", "Login Items", "Keyboard Shortcuts".
- Direct links also work with `open_url`:
  `x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture`,
  `x-apple.systempreferences:com.apple.Network-Settings.extension`,
  `x-apple.systempreferences:com.apple.BluetoothSettings`.
- Changes protected by a lock or password need the user: `ask_user`.
  Never change security or privacy settings the user didn't ask about.

## Control Center and menu bar
- Control Center is the switch icon at the top right (Wi-Fi, Bluetooth,
  sound, brightness, Focus). Volume keys: use the menu bar sound control or
  Control Center.

## Screenshots and text
- `cmd+shift+3` whole screen, `cmd+shift+4` area, `cmd+shift+5` options and
  recording. Files land on the Desktop by default.
- Copy `cmd+c`, paste `cmd+v`, paste without formatting
  `cmd+option+shift+v`, undo `cmd+z`, redo `cmd+shift+z`, select all
  `cmd+a`. Emoji picker `ctrl+cmd+space`.
- Text navigation: `cmd+left/right` line start/end, `option+left/right` by
  word, `cmd+up/down` document start/end; add `shift` to select.

## Dialogs
- Default button: `enter`; Cancel: `esc`. "Don't Save": `cmd+d` in many
  apps. Read the dialog before pressing anything — "Replace", "Delete" and
  "Erase" are sensitive.
- Open/save panels: `cmd+shift+g` to type a path; `cmd+shift+.` shows hidden
  files.

## Finish
- Leave the Mac in a tidy state: close only what you opened, unless asked.
