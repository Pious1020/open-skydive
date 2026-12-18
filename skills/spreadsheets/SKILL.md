---
name: spreadsheets
description: Work in Google Sheets, Numbers or Excel — navigating cells, entering data and formulas, sorting, filtering, charts and summaries. Use for any spreadsheet, table, budget or data-entry task.
---

# Spreadsheets

## Open
- Google Sheets: `open_url "https://sheets.new"` for a new sheet;
  existing ones via `sheets.google.com`. Numbers: `open_app "Numbers"`.
  Excel: `open_app "Microsoft Excel"`.

## Navigate by keyboard (much more reliable than clicking cells)
- Jump to a cell: Google Sheets / Excel — click the Name box (left of the
  formula bar), type `B12`, `enter`. (`ctrl+g` in Excel also works.)
- Arrow keys move one cell; `cmd+arrow` jumps to the edge of the data;
  `cmd+shift+arrow` extends the selection there.
- `tab` moves right, `enter` moves down; after a row of `tab`s, `enter`
  returns to the first column of the next row — ideal for typing tables.
- Select all data: click a cell inside, `cmd+a`.
- Read values from the formula bar when cells are too narrow to show them.

## Entering data
- Type a whole row at once: `type_text "Rent\t1200\t2025-01-01\n"` (`\t`
  moves right, `\n` goes to the next row).
- Edit a cell without wiping it: `enter` (Sheets/Numbers) or `ctrl+u` /
  `F2` (Excel) to edit in place.
- Dates: type in ISO form (2025-01-31) to avoid locale confusion.

## Formulas
- Start with `=`. Useful ones (same in all three, with small differences):
  `=SUM(B2:B20)`, `=AVERAGE(...)`, `=COUNTIF(A:A,"Paid")`,
  `=SUMIF(A:A,"Food",B:B)`, `=IF(B2>100,"High","Low")`,
  `=XLOOKUP(key, lookup_range, return_range)` (or `VLOOKUP(key, range, col,
  FALSE)`), `=UNIQUE(A2:A)`, `=FILTER(A2:C, C2:C>0)` (Sheets/Excel 365),
  `=TEXT(A2,"yyyy-mm")`, `=ROUND(x,2)`.
- Fill a formula down: select the cell and the range below, `cmd+d`; or
  double-click the fill handle.
- Absolute references: `$B$1` when copying a formula should keep the cell.
- After entering formulas, check a couple of results by hand. Watch for
  `#REF!`, `#N/A`, `#VALUE!` and fix the cause.

## Sort, filter, format
- Sheets: Data ▸ Sort range / Create a filter. Excel: Data ▸ Sort / Filter
  (`cmd+shift+f` toggles filters). Numbers: the Organize (Sort & Filter)
  panel on the right.
- Freeze the header row: Sheets View ▸ Freeze ▸ 1 row; Excel View ▸ Freeze
  Top Row.
- Currency/percent: Sheets Format ▸ Number; Excel `cmd+1`; Numbers Format
  panel ▸ Cell.
- Charts: select the data, then Insert ▸ Chart (Sheets/Excel) or the Chart
  button (Numbers).

## Care
- Don't overwrite existing data: check the target range is empty or confirm
  with the user. Deleting rows/sheets of someone's data needs confirmation.
- Sharing a sheet is sensitive: confirm people and access level.

## Finish
- Say the key results (totals, counts) in a sentence and `done`.
