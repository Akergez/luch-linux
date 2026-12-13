# Automatic crash reports

luchd, luchctl and luch-recv tell the developers by themselves when they crash or when something fails that ends a
session or a feature, so that it gets fixed without anyone filing an issue. The code is `luch-proto/src/crash.rs`
(the `crash` feature); luch-win does the same (its `src/crash.rs`).

## When

- **A panic** on any thread (level `fatal`). The panic hook writes a small file to the spool,
  `~/.config/luch/crashes/`, before the process goes; it is sent at once from a background thread when the process
  lives on, or by the next Luch program that starts.
- **A failure the program lives through** (level `error`): luchd's mirroring session ending with an error
  (`session`), the video capture or encoder failing (`video`), luchd not starting (`startup`); luch-recv's picture or
  sound decoder failing (`picture`, `sound`), a session that cannot start (`session`) and not being able to listen
  (`startup`). luchctl reports its panics only: its other errors are luchd's answers or typing mistakes.
- **An encoder that refused at a show's start** (level `error`, component `encoder`), even when the show went on: luchd
  steps down its ladder (the codec picked, the GPU's other codecs, H.264 on the CPU last) and reports each refusal
  once a process, with the render node and its GPU (`node_gpu`: maker and kernel driver), the codec, the encoder
  (`av1_vaapi`, `luch-kms/hevc_vaapi`, `x264enc`, …), the error and what took over, so that the GPUs that refuse an
  encoder they opened in the probe are known.

## What is sent

One Sentry event per failure, POSTed as an envelope to the DSN's envelope endpoint
(`https://<host>/api/<project>/envelope/`, `X-Sentry-Auth: Sentry sentry_version=7, sentry_key=<key>,
sentry_client=<prog>/<version>`):

- `level` (`fatal` or `error`), `platform` `native`, `release` `<prog>@<version>` (`luchd@0.4.0`);
- `exception`: the type (`panic`, or the part that failed: `session`, `video`, …), the message, and for a panic the
  stack: function names, source files and lines (of the program's own code and the libraries it is built from);
  `extra.location`: the file and line of the panic;
- `fingerprint`: the kind, the part, the message with its numbers left out and the first three of the program's own
  functions, so that the same failure is one issue;
- tags `prog`, `install`, `os`, `os_version`, `arch`, `kind`, `component`, `thread` (the thread's name); contexts
  `os` (name, version, kernel) and `device` (the CPU architecture);
- `user.id` and the tag `install`: an anonymous id of this computer's Luch, 32 random hex digits made once and kept in
  `~/.config/luch/install-id` (delete the file for a new one). It says which reports came from the same computer;
  it is made from nothing about the computer or the person;
- luchd also sends its setup: tags `desktop` (`XDG_CURRENT_DESKTOP` and the session type), `gpu` (the GPUs' makers
  and kernel drivers), `va_driver` (`LIBVA_DRIVER_NAME` when set), `flatpak`, and for the show running `path`
  (`portal`, `kms`, …), `codec` and `encoder`; extra data `gstreamer` and `pipewire` (their versions);
- luchd also sends its own last log lines (`extra.log`: at most the last 200 lines, each cut to 400 bytes, 32 KiB
  in all), and with a sound capture that failed for good the last 40 lines of the user's journal for PipeWire, its
  Pulse server and WirePlumber (`extra.journal`, at most 8 KiB).

**Not sent**: files, the screen, what was shown, the user's name, the computer's name, the names of the TVs, phones
and computers it talked to, home directories (`/home/<user>`, `C:\Users\<user>`), IP and MAC addresses, e-mail
addresses, in any of the above, the log lines included. They are replaced (`<user>`, `<host>`, `<name>`, `~`,
`<ip>`, `<mac>`, `<email>`) before the report is written to disk. No event carries the computer's name
(`server_name`).

**Not reported** at all: what is nobody's failure and is told to the person instead: a cancelled dialog, a receiver
that ended the show or is busy, the shared screen gone, the fast mode without luch-kms or its permission, what this
computer lacks for the capture.

## How often

The same failure at most once an hour, and at most 30 reports a day from one computer; a failure repeating in a
loop is written once. At most 20 reports wait in the spool, none longer than a week. Sending runs in a background
thread with a 10 s timeout and never stops or crashes the program: without a network the report waits for the next
start, a server that says it is busy (HTTP 429, 5xx) is asked again later, one that refuses (other 4xx) gets
nothing more of that report.

## Turning it off

`luchctl reports auto off` (`on` turns it back on, `luchctl reports auto` says which): it writes `off` to
`~/.config/luch/auto-reports`, which every Luch program of this user reads before writing or sending a report, and
drops the reports waiting. On Windows: **Send Crash Reports Automatically** in the tray menu.

## Problem reports and their files

A report the person sends (**Report a problem…**, **Send**, `luchctl report --send`, docs/dbus.md `SendReport`) is not
automatic and goes the same way: one GlitchTip event per send, with the report's id in the `report` tag (the number
`LUCH-…` is its start; a computer joining a TV's report carries the TV's, PROTOCOL.md 6d). GlitchTip drops Sentry
attachments, so the report's files (the zip, the files the person attached) go as PROTOCOL.md 6b says: small ones in
the event, the others to luch-files (`/luch-files/<event id>/<name>` on the DSN's host) after it, with retries
(`luch_proto::report_files`, the same rule as every sender; luch-parity `spec/report_files.json`).

## Where reports go

The DSN is the same as **Report a problem**'s: `LUCH_REPORT_DSN=<DSN> cargo build`, or `LUCH_REPORT_DSN` in the
program's environment at run time (empty: nothing is sent and nothing is written; tests and CI run so). Release
builds of this repository take it from the `REPORT_DSN` secret of the CI (GitHub's, and ALS's for the RPMs) and
send as environment `production`. A build given none (a local or development build, a fork) sends to Luch's own
project (`luch_proto::crash::FALLBACK_DSN`) as environment `dev`, so that its events are told apart.
