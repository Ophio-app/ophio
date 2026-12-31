# Personal trouble recorder

Only personal builds include this. [What it records, where it goes and how to build with it](PERSONAL-BUILDS.md).

The phone only delivers trouble records after the current authentication advertises `trouble_log_v1`. It keeps at most 256 records across pairings. Failures and actual taps survive routine connection noise; if space still runs out, a pairing gets its own loss count. No storage write or network request runs on a tap. Only the personal web build annotates fixed interface wording or includes the recorder.

The private build marks fixed button labels and notice wording at the call site. It does not read a control's DOM text or match a notice against words from another part of the app. Dynamic labels, exception messages, and ambiguous controls remain unnamed even if their content happens to equal a built-in phrase. Secret areas still suppress control names. When adding a shared control to the transform, make sure it forwards the callback reference to the actual control. Untagged controls still record their role and whether the tap had an effect.

Foreground outages keep the first occurrence of each unavailable state and the eventual duration. While hidden, the phone keeps one summary per pairing per five-minute window, or ends the window when the app returns to the front. The private v1 wire envelope is unchanged. A summary has all normal line fields, with `route: "/unknown"`, `kind: "shown"`, `code: "connection_background"`, and `tone: "info"`. Its `at` is the first observed transition. Its `text` has this exact shape, with nonnegative integer counts and the longest observed outage in milliseconds:

```text
direct=0 relay=1 reconnecting=100 offline=100 unpaired=0 max_ms=10000
```

An intentional pause records `kind: "shown"`, `code: "connection_parked"`, `tone: "info"`, `text: "Background connection paused"`. It is not an outage. Pass `{ intentional: true }` only for the phone's deliberate pause, not for a refused wake or an unreachable computer. These two information records describe the connection, not a notice actually seen on screen; readers should classify them by code before handling ordinary notices.
