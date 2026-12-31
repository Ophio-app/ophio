# Accounts

Accounts holds the sign-ins and keys that tasks on a computer use. Each
computer has its own, in the app under Settings › Accounts. Every active
account goes to every task the computer starts, on Claude Code, Codex or any
other agent. Keys and tokens stay on the computer: the phone sees each
account's name, who it is signed in as and its state, never a secret.

## What ships

| Service | Kind | Signs in with | Tasks receive |
|---|---|---|---|
| Claude Code | Agent login | `claude auth login`, on the computer or the phone | The agent uses its own login |
| Codex | Agent login | `codex login`, or `codex login --device-auth` from the phone | The agent uses its own login |
| Antigravity | Agent login | Google, through `agy acp --login`, or a Gemini API key pasted on the phone | The agent uses its own login, or the key as `GEMINI_API_KEY` for Antigravity runs only |
| GitHub | CLI login | `gh auth login --web` | `GH_CONFIG_DIR`, a private folder for this account |
| OpenRouter | API key | The key, pasted on the phone | `OPENROUTER_API_KEY` |
| Google (Gmail) | OAuth app | Google's page, with your own OAuth client | `GOOGLE_OAUTH_ACCESS_TOKEN` and `GOOGLE_APPLICATION_CREDENTIALS` |

**Add a service** adds any other in one of three shapes:

- **API key:** a name, the environment variable tasks receive it in, an
  optional https address that answers 200 when given the key, and an optional
  security page.
- **OAuth app:** the sign-in and token addresses, the scopes and the variable
  for the access token. Then give it your OAuth client at the computer (below).
- **CLI login:** the sign-in, status and optional sign-out commands, and the
  variable that names the tool's config folder, such as `CLOUDSDK_CONFIG`.

Adding a service needs the phone's **Terminals** permission as well as
**Accounts**, because a service's variable reaches every later task and a CLI
login runs the commands it names. Setting or replacing the key of a service
already in Accounts needs only **Accounts**. Programs Ophio started, such as an
agent's task, can't add a service or set a key.

An API key's or OAuth app's variable must be named like a key: it ends in
`_API_KEY`, `_KEY`, `_TOKEN` or `_SECRET`, such as `MY_SERVICE_KEY`. No service
may set a variable the computer or Ophio itself needs, such as `PATH`, `HOME` or
`GH_TOKEN`, nor one that agents and common tools read to choose where they
connect, which account they use or what extra code they load: the `ANTHROPIC_`,
`CLAUDE`, `CODEX_`, `OPENAI_`, `GEMINI_`, `GOOGLE_`, `GIT_`, `GH_`, `SSH_`,
`NODE_`, `NPM_`, `PERL`, `PYTHON`, `RUBY` and `JAVA_` families, proxy and
certificate settings, and a few more. A service an older Ophio added under such
a name still shows, as needing attention, but tasks no longer receive it;
delete it and add it again under another name.

## Signing in

Sign-ins happen on the computer, in its normal browser, controlled from the
phone:

1. On the phone, open Accounts, pick the service and tap **Sign in**. The phone
   asks for its own unlock first.
2. The computer starts the service's official sign-in, which opens its browser
   at the provider's page. The phone switches to Desktop control with a strip
   along the top: "Signing in to GitHub", and Cancel.
3. Sign in there. The password manager in that browser fills passwords and
   passkeys; the phone keyboard types anything else. When the provider shows a
   code, as GitHub does, the strip shows it with **Type code**.
4. The computer waits for the official tool to finish, then checks who is
   signed in with the tool's own status command. The strip says who, and goes
   back to Accounts.

A sign-in that fails, is cancelled or takes longer than 10 minutes is said so
plainly, and nothing is saved.

### Claude Code and Codex, from the phone

Claude Code and Codex can also be signed in again entirely from the phone, in
its own browser, so a sign-in that lapses while you are away can be fixed
from anywhere. No model or agent run is involved.

1. Tap **Sign in again** on the account, on a "Claude isn't signed in" notice
   in Needs you, or on its notification. The phone asks for its own unlock.
2. The computer starts the agent's own sign-in, the kind meant for finishing
   on another device, and sends the phone the provider's page. Nothing opens
   on the computer's screen.
3. Tap **Open the sign-in page** and sign in there.
   - **Claude Code:** the page then shows a code. Copy it, paste it into
     **Paste the code from the sign-in page** and tap **Sign in**. The
     computer types it into Claude Code once. A code Claude Code refuses is
     said so, and you can paste it again.
   - **Codex:** the phone shows a one-time code, with **Copy**. Enter it on
     the page. This works only once your ChatGPT account allows it: turn on
     **Enable device code sign-in for Codex** in ChatGPT's security settings
     (chatgpt.com/settings/security). Where it isn't on, the phone says so and
     links there.
4. The computer checks with the agent's own status command and the phone says
   who is signed in.

**Finish on the computer's screen instead** keeps the sign-in described
above. The page's link and the pasted code cross the paired, encrypted link
once; neither is logged, saved or shown again. Only a phone that may manage
accounts sees the link or Codex's code; anything else that asks, a program
Ophio started among them, sees only the provider's name. A pasted code goes
only to the sign-in it was copied for. A computer that doesn't offer this yet
(an older Ophio) keeps the computer's-screen sign-in only.

On Windows, Claude Code also opens its own sign-in page in the computer's
browser while you finish on the phone: Ophio can't stand in for the browser
there. Close that page; the sign-in on the phone isn't affected.

### Antigravity

Antigravity signs in one of two ways, and its account says which is in use:

- **A Google account.** Tap **Sign in**. The phone opens Google's page; after
  signing in, copy the code (or the whole address the page ends on) into
  **Paste the code from the sign-in page**. Like Claude Code's code, it crosses
  the paired link once and is never logged or saved.
- **A Gemini API key.** Tap **Use a Gemini API key** and paste a key from
  Google AI Studio. It goes into the computer's keyring, the same as any
  other key, and only Antigravity runs receive it. The computer refuses it when
  the keyring is locked, rather than keeping it in a plain file.

Google's terms for Antigravity, as of December 2026, let another program run
the unmodified Antigravity program through its supported interfaces: wrapped
by another app, called as a tool or helper of another agent, or run without a
window. So with either sign-in, Ophio runs Antigravity for chats and tasks you
start, for scheduled tasks, for automatic follow-ups and for reviews it
starts. The terms still forbid using Antigravity's sign-in directly in other
software, using it as a plain model service, and sharing one person's access
with others: Ophio only ever starts Antigravity itself, for you. Ophio never
uses the Google sign-in itself and never calls Google with it. The only thing
it does with the sign-in is hand Antigravity a copy, for a helper (below),
that holds just its access token and is kept inside the helper's sandbox. An
Ophio computer from before these terms still runs only the turns you start
yourself with a Google sign-in, and its Accounts screen says so. The plan
shown is Antigravity's own tier, such as "Antigravity Starter Quota".

**Sign out** removes a saved key; with no key saved, it ends Antigravity's own
Google sign-in.

Antigravity can also be an allowed helper of a Claude Code or Codex model
(Library, then the model's **Helpers**), on a Linux computer with a Google
sign-in. Such a helper only ever reads: Ophio starts it in its helper
sandbox, which lets it read only the project and reach only Antigravity's
Google services, with no other settings or keys of yours. It is given the
current access part of the Google sign-in, never the part that renews it,
and that token is hidden from its answer. The copy is deleted when the
helper ends, and any copy a crash left behind is deleted when Ophio next
starts. Antigravity can't turn off its own helpers, so if it starts one, or
takes more steps than Ophio can follow, Ophio stops it and the main agent is
told the helper was refused. A helper isn't started while Antigravity is
paused in Accounts or set to use a Gemini API key there. On a Mac or Windows,
or with only a Gemini API key, Antigravity isn't offered as a helper, and
Antigravity can't have helper rules of its own.

### When an agent isn't signed in

The computer checks whether Claude Code and Codex are signed in when it
starts, every few minutes after, straight after a task is refused because one
isn't, and after a sign-in in Accounts. It also notices a run that the agent
refused because its sign-in expired ("Please run /login", or Codex's refused
refresh). An agent that is installed but has never been signed in on this
computer raises nothing, and nor does one you sign out yourself in Accounts,
until it has been signed in again. Otherwise each phone that may manage
accounts gets one notice in Needs you, and one notification: "Claude isn't signed in on
Studio", with **Sign in again** and **Not now**. Not now puts that notice away
for this lapse; once the agent has been signed in, the next lapse alerts
again. An older version of the app isn't sent the notice. It names the computer, so with several computers, or in **All
computers**, the button signs in on the right one. There is one notice for
each lapse, however often it is seen; it goes away once the agent is signed
in again. After a refused run the notice stays until a sign-in finishes or
the model answers a later run, since the agent's own status command can still
say "signed in" for a login it can't renew. A run that started before the
latest sign-in in Accounts, and so had the older one, raises nothing when it
is refused, whether or not a notice was open.

Ophio's background Claude checks run one at a time for the computer's user,
including account status, model choices and automatic update verification.
After getting an answer, Ophio closes the check's input and waits for Claude
Code to finish, so renewing and saving a sign-in can complete. A check that
stays stuck gets two minutes to finish before Ophio forces it to stop and
writes a warning to the service log. Cancelling the request does not cancel
that cleanup. Runs you start yourself keep their normal controls.

The service log also records when Claude's reported state changes between
signed in and signed out. It contains no account name, email or credential.
A failed status check is not treated as a sign-out, and a status answer alone
does not clear a notice raised by a run that refused the login.

For an API key, tap **Set key** (or **Replace key**) and paste it, or let the
phone's password manager fill the one field. The key crosses the paired,
encrypted link once and is never sent back. A key must be at least 8
letters, digits or punctuation, without spaces or quotes (`" ' \` < > &`), so
Ophio can find and hide it wherever it shows; one that isn't is refused. The
same goes for an OAuth client's secret and for the tokens a provider sends: one
Ophio couldn't hide is refused, and the sign-in or refresh says so.

Google needs your own OAuth client, a Desktop app created in Google Cloud
Console. Download its client JSON, then open Google in Accounts and tap
**Choose the client file**, or at the computer:

```sh
ophio accounts set-client google client.json
```

Either way the client goes into the computer's keyring, after the phone's
unlock when it comes from the phone; the file can be deleted after.

**Password manager on this computer**, a card shown until you tap **It's set
up**, names the computer's default browser and opens your password manager's
extension page there, so it is ready before the first sign-in.

## Each account

Tapping an account shows who it is signed in as, when it was last checked and
the tasks using it now, with:

- **Sign in** or **Sign in again**, and **Check now**;
- **Pause** or **Resume**. Pause stops the account being given to tasks that
  start after it, and `ophio token` from renewing it. Tasks already running
  keep what they were given when they started. A token being fetched when
  the pause comes is given to no one. Programs you run yourself aren't
  affected. A paused agent login starts no new tasks on that agent;
- **Sign out**, which first cancels a sign-in still going for the account,
  then runs the service's own sign-out, revokes Google's refresh token, or
  forgets the key. If the service's own sign-out fails, or its folder can't be
  removed, Accounts says so and leaves the account as it was, to try again.
  Until a sign-out ends, the account can't be signed in or given a key;
- **Delete permanently**, which also forgets the account's keys, removes a
  service you added, and opens the provider's security page on the computer
  where a session or key has to be ended by hand. A delete whose sign-out
  fails keeps the service, and opens nothing.

Ophio's GitHub sign-in asks for the `workflow` permission too, so an agent
can add or change the automated checks in `.github/workflows`. An older
sign-in without it keeps working for everything else; its row says **missing a
permission**, and **Sign in again** asks for it. Agents are told to point you
there rather than to a terminal command.

Sign in, Set key, Choose the client file, Add a service, Sign out and Delete
each ask for the phone's own unlock, every time. A phone with no secure screen
lock can't be asked, so those actions are refused there until one is set;
Pause and Pause all still work.

**Pause all**, at the top, pauses every account at once, for a lost phone or a
worrying moment. Tasks already running keep what they were given, so stop any
that must end too. At the computer:

```sh
ophio accounts pause-all
```

Accounts are checked every 15 minutes with each service's own status command,
and once at start. The history of sign-ins, pauses, sign-outs and deletions,
with the device and time, is kept on the computer; the phone shows the latest
50. It holds no keys.

## Which phone can

Account actions need the **accounts** permission, which only the computer can
give, device by device:

```sh
ophio devices allow "Example phone" accounts control
```

Replace `Example phone` with the name shown by `ophio devices`.
`control` lets that phone use Desktop control to sign in. Revoking a phone's
pairing takes both with it.

## Where secrets live

- Keys, refresh tokens and OAuth clients go in the computer's keyring on
  Linux (Secret Service), each item named "Ophio: <account> <item>". If no
  unlocked keyring can be opened, they go in a file only your user can read,
  and Accounts says so. On Windows they go in such a file, encrypted with
  Windows data protection.
- Once Ophio has kept anything in the keyring, a later start with the keyring
  locked or not running keeps new values in the file, and signing out or
  deleting an account is refused with "The keyring is locked or not running":
  what is in the keyring can't be removed until it is unlocked. When the
  keyring is back, a value left in the file is moved into it. If a copy of
  an item is in a locked part of the keyring, signing out or deleting removes
  the copies it can reach and then reports that the rest needs the keyring
  unlocked, so the account is kept until you try again. A removal the keyring
  wants confirmed on the desktop counts as not done, and is reported the same
  way.
- Setting a value removes the copies kept in other parts of the keyring, for
  instance while another part was the default, so the new one is what is
  read. A copy in a locked part is reported, and the value read is the one
  just set.
- When a renewed Google sign-in can't be saved, because the keyring locked
  meanwhile, Ophio keeps using it until it stops and the account shows as
  needing attention. Unlock the keyring, then tap **Check now** to save it.
  A renewal that finishes after you sign in again is discarded, so the newer
  sign-in stays.
- CLI logins keep their token in the tool's own store, in a private folder per
  account under Ophio's data.
- Agent logins stay in the agent's own store, as when you sign in yourself.
- Ophio writes nothing secret to the database, logs, events, transcripts or
  notifications. What a task prints, and what a tool shows when it asks for
  approval, is masked: every key, token and client secret Ophio holds is
  replaced before the output is stored or sent to the phone, from the moment
  Ophio first reads it, including a value split across pieces of streamed
  output and one replaced while the task runs. What Ophio held and has since
  replaced or signed out stays masked too, the latest 1,024 such values. Where
  a preview is cut to fit, what is left of a cut value is hidden too, unless
  only its first 1 to 3 characters are left; those show. A value a task re-encodes (URL-escaped, base64)
  is not recognised. Ophio never reads agent logins or the tokens an added
  CLI login keeps in its own store, so those aren't masked; GitHub's token,
  which Ophio reads with `gh auth token`, is.

## For tasks

A task receives each active account's variable when it starts. A task that
runs long enough for its access token to expire can ask for a fresh one:

```sh
ophio token google
```

It prints the account's key or a fresh access token. Inside a task, it works
for the accounts that task was given, and only while the task runs; the task
receives a credential for this, masked like the rest. At the computer, outside
a task, it works for any account. Either way Ophio must be running and the
account active.

A Chat conversation that is held to what it may read gets its accounts too.
Where an account's variable names a file or folder, such as GitHub's sign-in
folder or Google's credentials file, the conversation may read it, whatever
else it may read. GitHub, like any internet service, still needs the
conversation's **Internet** on.

`ophio accounts` lists each account and its state; `--json` gives the full
result.

## What agents are told

**Settings › Agent apps › Agents can ask me questions** is on by
default: an agent asks when something is unclear, on the phone and in a
notification, and waits. Off, every run is told to make the best choice it
can and say what it chose and why, so you can change it, and to stop and ask
only when a choice can't be undone or only you can know the answer. The
setting is kept on the computer and needs the Manage access permission to
change.

Every run you work with is also told that when it is blocked it must say which
system is blocking it (an Ophio setting, GitHub, Claude Code, Codex, the
computer, the network or the project's own tools), how you can fix it, and the
pros and cons of each fix, pointing to the place in Ophio where there is one.

## Removing Ophio

`ophio uninstall-data` signs out what it can first: it revokes Google's
refresh token, runs each CLI login's own sign-out and removes every Ophio item
from the keyring. Agent logins are yours and are kept. It then lists any
account whose sign-in or key may still work, with the page where you end it.
`gh auth logout` does not revoke the token at GitHub, so a signed-in GitHub
is always listed.
