# 19: Tables and SQL

> **Design approved 2026-12-20.**

**Goal:** an admin finds what they look for in any table, and writes SQL with help. The second of [round 2](later/admin-polish-2.md).

## Scope

- **One table component** for every table of the dashboard: search, a filter for each column, sorting, pages, and full screen. Sorting and search keep the filters.
- **Data in tabs:** Tables, Query, Migrations, Snapshots, each with its own address.
- **A simple SQL editor of our own:** highlighting, line numbers, completion of keywords, tables and columns, Ctrl or Cmd with Enter to run, and the last queries of this browser.

## Main choices

1. **Search covers all of the data, not the page shown.** Rows of the app's tables, logs and the audit trail are searched, filtered and sorted by the server. Lists that are whole in the browser, such as users or a query's result, are handled there. A table with all its rows and five or fewer only sorts: the owner found the search and buttons too much there (2026-12-20).
2. **Column names come from the schema and values are bound,** never put into the SQL. A search runs as queries do: it cannot write, and stops after 5 seconds. A search over a large table reads all of it, and may stop there.
3. **The editor is a text field with colors behind it,** written here, with no code of others: the owner chose this over CodeMirror (2026-12-20), since the dashboard holds admin rights. The field stays a real text field, so typing, selecting, undo and screen readers work as anywhere. The colored copy behind it follows it as it scrolls.
4. **It reads only as much SQL as it must:** words, strings, quoted names, numbers and comments. It does not parse, check or format. Completion offers tables, columns and keywords for the word being typed, and columns first of the tables that the query names.

## Steps

1. **The server** searches, filters and sorts rows, logs and audit entries. *Built:* `/api/data/rows`, `/api/logs` and `/api/audit` take `search`, `f.column`, `sort`, `desc` and `page`, and say whether there is another page. Without any of them, logs and the audit trail answer as before, so the commands and the admin MCP are unchanged. Search ignores the case of letters, of ASCII only in rows. People in the audit trail are found by address or name, though it stores IDs; a user in the logs only by ID, since the request log holds no addresses. A search of logs or the audit trail stops after 5 seconds, and says so.
2. **The component,** on every screen with a table. *Built:* the one function that made tables now makes them with search, a filter row behind a button, sorting by the heading, pages of 25 and full screen, which Escape leaves. A table with more on the server asks for them: rows of the app's tables, logs and the audit trail. What was chosen stays when a screen is drawn again. `check.mjs` sorts, filters, searches and fills the window, and now skips controls in closed sections when it tabs.
3. **Data's tabs.** *Built:* Tables, Query, Migrations and Snapshots, as links, each with `?tab=` in its address. A table's rows are under Tables.
4. **The editor.** *Built:* a text field over a colored copy of its text, with line numbers, completion of tables, columns, keywords and a few functions, columns first of the tables that the query names, and after `table.` those of that table. Tab takes a completion while the list is open, and leaves the field otherwise. Ctrl or ⌘ with Enter runs. The last 10 queries are in the browser's storage, and signing out forgets them. No code of others. The copy needs room below and to the right, or it cannot scroll as far as the field with its scrollbars. Tried in headless Chrome: completion, colors, scrolling both ways, and undo, also of a completion.

## Done when

- A value on the last page of a table of 10,000 rows is found by search, and sorting keeps the filter.
- A column name or value with quotes or SQL in it is only ever data.
- Every control works by keyboard, also in full screen, and axe-core finds nothing.
- The editor completes a column of the table that the query names, and Tab still leaves the field when no completion is open.
