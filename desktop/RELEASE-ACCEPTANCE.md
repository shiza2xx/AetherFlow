# Native AetherFlow release acceptance

## Windows preview

The delivered 0.1.5 ZIP was compiled with the opt-in Windows Codex preview feature. [Installer run](https://github.com/shiza2xx/AetherFlow/actions/runs/50390585465) installed it over 0.1.4 in the existing custom installation folder, then opened the exact saved Character using the new binary. The Windows window, Start menu link and preservation after uninstall also passed. This is not the in-app updater. The ZIP is unsigned. [Codex preview notes](WINDOWS-CODEX-ACCEPTANCE.md) explain the manual signed-in smoke test, which remains open.

## Unity Report / Planner

The [offline regression](https://github.com/shiza2xx/AetherFlow/actions/runs/50394137287/job/155479589844) exposed a native/local task ID that the MCP Planner could not resolve. Outgoing MCP Unity report receipts and list responses now return the same project-scoped task ID as the Planner; native report files and the UI retain the existing local keys. The regression proves exact media hashes, no cross-project task lookup, no automatic approval by publishing, explicit completion enabling the dependent task, and reopening after restart.

This uses synthetic PNG/MP4 files, not Unity captures. The remaining real acceptance requires a disposable Unity project (not a user's active project), a verified delivered model with animation/materials, an intentional edit, before/after evidence from the Editor, an attached report under the right task, and then opening the actual dependent task after explicit approval.

## Native updater

The same CI run verified a test-only signed native Windows manifest and the exact installer length/SHA-512 checks with ephemeral fixture keys. Signed manifests bind repository, release channel, version and the native binary name; old versions, Electron assets, unknown keys and changed bytes cannot become updates. A separate [Windows and Linux run](https://github.com/shiza2xx/AetherFlow/actions/runs/50395779945) verifies that offline staging uses only exact bytes, refuses a preexisting file, rejects short or changed payloads, and rechecks the staged file. The [redirect-policy tests](https://github.com/shiza2xx/AetherFlow/actions/runs/50397385745) reject the Electron package, untrusted hosts and non-HTTPS redirects. The native feed path is prospective and is not published. This code is not wired to distribution, download, or installer execution. The native feed, release trust key, packaged-version source, guarded staging, explicit save-and-apply flow and Windows A→B updater test remain open. No signing secret was read or used.
