# LogScope

A fast log viewer for Windows with no commercial dependencies. It opens large
files without freezing, works out the format and the encoding on its own, and
lets you follow a live log while it is being written.

![LogScope with a 200 000-line log open](docs/captura.png)

## What it does

- **Opens huge logs.** The view asks the core only for the rows you are looking
  at, so a file with hundreds of thousands of lines opens in seconds and
  scrolling stays smooth.
- **Works out the format on its own.** Picks up the date and time, the level,
  the thread, the tag, the logger and the message with no configuration, and
  groups records that span several lines.
- **Reads the file's real encoding.** UTF-8, UTF-16, UTF-32, the Windows and
  console code pages, and it works it out when there are no clues.
- **Opens Windows Event Logs and ETW traces.** `.evtx` and `.etl` files are
  opened through their own APIs instead of read as text, with their full set of
  columns and live tail.
- **Filters by level and by text**, with the levels one click away.
- **Respects the written time**: the date and time columns show the digits in
  the file, and if the log comes from another time zone that is noted in
  **Properties** so ordering and date filters use the right instant.
- **Colours** rows or words with rules of your own per log.
- **Follows the file live** with autoscroll, and warns when it rotates or
  truncates.
- **Tabs and combined view**: several logs open at once, or interleaved by
  instant in a single view.
- **Drag and drop**: drop a `.log` onto the window and it opens.

## Getting started

1. Download `LogScope.exe` from the
   [latest release](https://github.com/killo3967/LogScope/releases/latest).
2. Run it. It is a single file: no installer and nothing to configure.
3. Drag a log onto the window, or open it with **Browse…**.

LogScope uses WebView2, which already ships with up-to-date Windows 10 and 11.
Since the executable is not digitally signed, Windows may show a SmartScreen
warning the first time: open it with **More info → Run anyway**.

## Opening a log

There are three ways: typing its path and pressing **Open**, using **Browse…**
to walk the directory tree, or dragging it from Windows Explorer and dropping it
on the window. Dropping several files opens one per tab, in the order they were
dropped.

## Recognised formats

`auto` is the default parser and detects the format on open. These are real
formats, verified:

| Format | Example | Detected as |
|---|---|---|
| log4net / NLog | `2026-10-22 08:00:00,004 [1] DEBUG App - msg` | `auto` |
| Multi-line (Python) | `ts \n tag \n info \n logger: msg` | `auto` |
| LM Studio | `[2026-02-09 10:39:38][INFO][LM STUDIO SERVER] msg` | `auto` |
| Windows CBS | `﻿2026-10-15 22:45:21, Info  CBS  TI: --- …` | `auto` |
| opencode / structured | `timestamp=… level=INFO run=x message="…"` | `logfmt` |
| Delimited (pipe, CSV, ;) | `ts \| INFO \| logger \| thread \| msg` | `dsv` |
| No instants (text, YAML) | `---` / `events:` | `auto` (one line per entry) |
| UTF-16LE with BOM (eMule, .NET) | `24/10/2026 10:55:36: Stopping Kademlia` | `auto` |
| Windows Event Log | `System.evtx (binary, read via the Windows Event Log API)` | `evtx` |
| Windows ETW trace | `NetCore.etl (binary, read via the ETW API)` | `etl` |

`.evtx` files are not read as text: they are opened through the Windows Event Log
API. Live tail works on them too, and `Security.evtx` needs administrator rights.

`.etl` files are not read as text either: they are opened through the ETW API
(`OpenTrace`/`ProcessTrace`) and decoded with TDH. WPP events require a
manifest, so without one their message and properties show the raw payload, the
same as `tracerpt` without a TMF. Live tail works on them by polling.

If detection misses, the parser can be forced from the bar:

| Parser | Use | LogExpert equivalent |
|---|---|---|
| `auto` | Detects instant, level, thread, tag, logger and message | `AutoColumnizer` |
| `basic` | One line per entry, no grouping | `DefaultLogfileColumnizer` |
| `logfmt` | `key=value` pairs; splits out `Logger`, `Extra` and `Message` | — |
| `json` | One JSON line per entry; maps `@timestamp`, `level`, `logger_name`, `message` | `JsonColumnizer`, `JsonCompactColumnizer` |
| `clf` | Apache/Nginx: host, request, status, bytes, referer and user-agent | `ClfColumnizer` |
| `squarebracket` | `[date] [time] [level] [source] message` | `SquareBracketColumnizer` |
| `log4jxml` | Multi-line `<log4j:event>` events | `Log4jXmlColumnizer` |
| `glassfish` | `[#\|instant\|LEVEL\|…\|#]` | `GlassfishColumnizer` |
| `websphere` | `[date time:ms zone] thread component N message` | `WebsphereColumnizer` |
| `dsv` | Works out which column holds the time, level, logger, thread and message from its content | `CsvColumnizer` |
| `pattern` | Regex with named groups; `ts` and `level` are reserved | `RegexColumnizer` |
| `evtx` | Windows Event Log (`.evtx`), read via the Windows Event Log API | — |
| `etl` | Windows ETW trace (`.etl`), read via `OpenTrace`/`ProcessTrace` and decoded with TDH | — |

And if what fails is the split into columns, the **Columns…** button lets you
reassign each record line to its column (`time`, `level`, `thread`, `tag`,
`logger`, `message`, `ignore`).

On a single-line format, `auto` splits the **Logger** column when the logger
comes as `Logger - message` right after the level, which is the usual shape in
log4net and NLog:

```
2026-10-22 08:00:03,103 [12] WARN App.Servicio.Pedidos - reintento
                                       └── Logger ──┘   └─ Message ─┘
```

Without a level in front there is no header to split off, so a ` - ` in the text
stays inside the message (`2026-10-15 10:00:00 hola - adios`).

## Encoding

Log files are not always UTF-8. LogScope detects it in three steps: **BOM**
(UTF-8, UTF-16 and UTF-32, with UTF-32 before UTF-16 because they share a
prefix), a **zero pattern** for UTF-16 and UTF-32 without a BOM, and
**frequency analysis** when the header is not clean UTF-8; there it resolves
Cyrillic in CP1251 or KOI8-R, Shift-JIS, GBK, Big5, Greek or Hebrew.

In the second row of the bar, **Encoding** lets you force it: `auto`, UTF-8,
UTF-16 and UTF-32 LE/BE, Windows-1252/1250/1251, CP850 and CP437 (console),
ISO-8859-15, KOI8-R, Shift-JIS, GBK, Big5 and EUC-JP. It is needed because
single-byte code pages share the same bytes with different meanings and no
detector can always get it right. Changing it with a log open reloads it
straight away. Next to it, **Format** picks the parser.

Example pattern for the log4net format:

```
^(?P<ts>\S+ \S+) \[(?P<Thread>\d+)\] (?P<level>\w+) (?P<Logger>[\w.]+) - (?P<Message>.*)$
```

## Filtering and searching

The second row of the bar has the text filter and the levels: **TRACE**,
**DEBUG**, **INFO**, **WARN**, **ERROR**, **FATAL** and **UNKNOWN**. Each chip
switches off and on with a click, and they combine with the text: the errors of
one particular service is a matter of switching the rest off and typing its
name.

## Colour rules

**Rules…** button in the bar. Each rule has a pattern, a colour and two
decisions:

- **Word** or **whole row**: colour the match or the whole line.
- **regex** and **Aa**: regular expressions and whether they must distinguish
  upper from lower case.

Rules belong to each file, not global: the same log gets its colouring back
when you reopen it. Three useful details:

- With text selected in the grid, the context menu offers to create the rule
  with that text already written in.
- The first rule that matches wins, so order matters.
- Right-clicking a tab, **Copy colouring from…** brings in the rules from
  another log.

The rules panel is a window you can drag, so you can move it out of the way of
the rows you are colouring. If a regular expression does not compile, the field
is marked in red and the rule is ignored.

## Combined view

Select several files in the browser and press **Combine**. Each file keeps its
own parser, so different formats can be mixed, and entries are sorted by
instant:

- Different instants: chronological order.
- **Equal instants: the sources alternate in rounds** (`a0, b0, a1, b1…`), so
  two logs from the same second end up interleaved rather than in two blocks.
  If one source runs out of lines at that instant, the other carries on.
- Entries with no instant: at the end, in the order they were read.

The `Source` column shows which file each row comes from. Live tail **works
here too**: each file is watched separately and new lines are inserted in their
place by instant. Because that shifts row numbers, the selection is dropped when
lines arrive, and at equal instant the new ones go after the ones already there.

## Live tail

**Live tail** follows the file as it grows, and in combined views it follows
**all** the files at once. With **Autoscroll** ticked, the view moves down on its
own with every new line; if you scroll up, autoscroll unticks itself so it does
not fight with you, and a scroll from the tail itself does not switch it off.

On `.evtx` files the tail subscribes to the Windows Event Log API instead of
reading the file. On `.etl` traces it works by polling: the file is read again
and the events newer than the last one seen are appended.

## Settings

The gear in the bar opens the settings:

- **Reopen the last logs at startup**, with the full recipe they were opened
  with (paths, parser, pattern, delimiter, column mapping and encoding).
- **Start with tail active**.
- **Start with autoscroll active**.

## License

MIT: you may use it, modify it and redistribute it keeping the authorship
notice. The full text is in [LICENSE](LICENSE).

## For developers

If you are going to build it or touch the code, the requirements, the commands
and the tests are in [requirements.md](requirements.md). The design and the
technical decisions, in [SPEC.md](SPEC.md), and the repository working rules, in
[AGENTS.md](AGENTS.md). What is still left to do is in
[TODO.md](TODO.md).
