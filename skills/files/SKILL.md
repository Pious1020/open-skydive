---
name: files
description: Find, open, move, rename, organise and compress files and folders with Finder and Spotlight on macOS. Use for anything about files, downloads, folders or attachments; never deletes without confirmation.
---

# Files (Finder)

## Finding files
- Fastest: Spotlight. `key cmd+space`, `type_text "name of file"`, wait 1 s,
  check the results, then `enter` to open or `cmd+enter` to show in Finder.
- In Finder, `cmd+f` searches; click "This Mac" or the current folder scope,
  and use the + button for criteria (kind, date). Search in a specific folder
  when you can — it's faster and less noisy.
- Recent downloads: `open_app "Finder"`, then `cmd+option+l` opens Downloads.
  Switch to list view (`cmd+2`) and sort by Date Added.
- If a files MCP server is connected (tools like `files__search_files`,
  `files__list_directory`), use it for searching and listing — it's exact and
  doesn't depend on what's on screen.

## Going to a folder
- `cmd+shift+g` in Finder (or in any open/save dialog), type the path
  (`~/Documents/Taxes`), `enter`.
- Shortcuts: `cmd+shift+h` Home, `cmd+shift+d` Desktop, `cmd+option+l`
  Downloads, `cmd+shift+o` Documents, `cmd+shift+a` Applications,
  `cmd+up` enclosing folder, `cmd+down` open selected.

## Views and selection
- `cmd+1` icons, `cmd+2` list (best for sorting and selecting), `cmd+3`
  columns, `cmd+4` gallery. `space` Quick Looks the selection.
- Click a file, then `shift+click` for a range or `cmd+click` to add items.
  `cmd+a` selects all in the folder.

## Organising
- New folder: `cmd+shift+n`, type the name, `enter`.
- Rename: select, `enter`, type the new name, `enter`. Keep the extension.
- Move: `cmd+c` then in the destination `cmd+option+v` (moves instead of
  copying). Or drag onto a folder in the sidebar.
- Duplicate: `cmd+d`. Compress: right-click ▸ Compress.
- Tags: right-click ▸ choose a colour/tag.
- When sorting many files, say your plan first ("I'll move the 14 PDFs into
  Receipts/2025") and act in batches with list view.

## Deleting (careful)
- Never delete, empty the Trash or overwrite without the user's clear
  confirmation. `cmd+delete` moves to Trash — mark it `"sensitive": true`
  with a reason listing what goes ("Move 3 screenshots to Trash").
- Never use "Delete Immediately" or Empty Trash unless explicitly asked.
- If a "replace existing file?" dialog appears, choose "Keep Both" or stop and
  ask.

## Open / save dialogs
- Type `cmd+shift+g` and the full path to jump anywhere, then pick the file
  or type the file name and `enter`.

## Finish
- Tell the user where things are now (folder path), and `done`.
