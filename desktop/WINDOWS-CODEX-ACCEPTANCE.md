# Windows Codex: first-message and reopen acceptance

This is a migration checkpoint, not a claim that the Windows production chat is ready. AetherFlow uses the account already authenticated in the ordinary Codex CLI profile. It does not own login credentials, create a second profile, or change `config.toml`.

## Codex-enabled Windows preview

The opt-in `windows-codex-preview` Cargo feature was tested with native Codex CLI 0.173.0. [Windows / Linux QA](https://github.com/shiza2xx/AetherFlow/actions/runs/50389287273) passed three Windows checks with an empty ordinary `.codex` and the Linux offline first-send/recovery fixture. This did not authenticate an account or send a model request. Standard Windows builds still keep the production chat disabled.

Start the preview with `aetherflow-desktop.exe --codex-bin "C:\path\to\codex.exe"`, pointing at the official Windows x64 0.173.0 executable (not a CMD launcher). The exact executable is verified before accessing the CLI. Keep the existing `%USERPROFILE%\.codex` untouched. First Send must be initiated by the user. If it is not confirmed, use **Verify without resending**, not a replacement chat.

## Observed with the pinned CLI in a disposable Windows home

- [50364067791](https://github.com/shiza2xx/AetherFlow/actions/runs/50364067791): the native bridge launches the exact stock CLI and checks the ordinary `.codex` directory. No authentication or model request.
- [50376615249](https://github.com/shiza2xx/AetherFlow/actions/runs/50376615249): explicitly naming a fresh, empty durable thread then reading it leaves it directly readable and resumable by exact ID after process restart.
- [50382083736](https://github.com/shiza2xx/AetherFlow/actions/runs/50382083736): cold read and resume match thread ID, session ID, creation time, CLI and provider. Five list configurations returned zero rows, including without account-only, state-DB-only and working-directory filters. This establishes behavior in the disposable signed-out profile, not the result under an authenticated account.

Direct read is not proof that a session is unarchived, belongs to the right account, or may accept a turn. Do not remove the production checks to make the probe green. The official CLI returned source `vscode` on Windows; that field is not ownership evidence. Keep platform gating while testing the first-message path and support for the CLI build the user actually runs.

## First-message path and acceptance

The Linux [offline integration run](https://github.com/shiza2xx/AetherFlow/actions/runs/50385949737/job/155450952251) exercised the first send and verify-only recovery against the synthetic peer. It proved one initial turn, no duplicate on reopening, rejection of a wrong account, and exact-session recovery when membership becomes visible. The same run compiles the Production controls; it is not a GUI click-through or an authenticated provider run.

1. Compose without calling the model. On explicit Send, take the existing per-character lease, verify the local project, character, working directory, pinned CLI and ordinary profile, and attest the actual CLI account/workspace. An existing binding still follows the exact reopen path.
2. With no existing binding, start the new thread in the same process, attest the returned ID/tree, working directory, provider and read-only sandbox, and recheck the account and app-owned files. Do not adopt a thread by title, recent activity, or a nearby path.
3. Before dispatch, persist an exact one-attempt receipt scoped to character, verified account/workspace, thread and draft. A first turn must come only from the explicit Send. Never replay a turn on cancellation, timeout, restart, or ambiguous failure.
4. Save the normal binding only after checking the exact resulting session and unarchived membership from a fresh process. Keep the draft/reply in the open editor when the check fails and expose an explicit verify-only action instead of retrying. The no-resend receipt survives app restart; the editor draft itself is not journaled.
5. Check the flow first against an offline protocol fixture, including wrong thread/account/path, duplicate Send, interruption, app restart, and unknown delivery. Then verify it on Windows with the user's already-authenticated CLI, with no second profile and no unattended quota use.

The clean Windows install, update over the same folder and Character reopening are separate from live Codex, Unity Editor → report → next task, and the final redesign.
