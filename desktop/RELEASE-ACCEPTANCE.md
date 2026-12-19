# Native AetherFlow release acceptance

## Windows preview (historical; do not install 0.1.5)

The 0.1.5 preview was withdrawn before the approved redesign. The notes and
the installer run below are evidence only, not instructions to install it.
Test real Windows Codex only with a later candidate, when ready. The internal
[0.1.6 run](https://github.com/shiza2xx/AetherFlow/actions/runs/50403033668)
confirmed a manual same-directory installer overlay and reopening the saved
Character, not an update from inside the app.

The delivered 0.1.5 ZIP was compiled with the opt-in Windows Codex preview feature. [Installer run](https://github.com/shiza2xx/AetherFlow/actions/runs/50390585465) installed it over 0.1.4 in the existing custom installation folder, then opened the exact saved Character using the new binary. The Windows window, Start menu link and preservation after uninstall also passed. This is not the in-app updater. The ZIP is unsigned. [Codex preview notes](WINDOWS-CODEX-ACCEPTANCE.md) explain the manual signed-in smoke test, which remains open.

## Unity Report / Planner

The [offline regression](https://github.com/shiza2xx/AetherFlow/actions/runs/50394137287/job/155479589844) exposed a native/local task ID that the MCP Planner could not resolve. Outgoing MCP Unity report receipts and list responses now return the same project-scoped task ID as the Planner; native report files and the UI retain the existing local keys. The regression proves exact media hashes, no cross-project task lookup, no automatic approval by publishing, explicit completion enabling the dependent task, and reopening after restart.

This uses synthetic PNG/MP4 files, not Unity captures. The remaining real acceptance requires a disposable Unity project (not a user's active project), a verified delivered model with animation/materials, an intentional edit, before/after evidence from the Editor, an attached report under the right task, and then opening the actual dependent task after explicit approval.

## Native updater

For a packaged Windows build, set `AETHERFLOW_NATIVE_RELEASE_VERSION` at compile time to the same numeric version passed to Inno Setup. Unmarked developer builds do not check or install updates. The app checks GitHub on startup and on demand in Settings. A newer signed native offer enables download and validation; installation is explicit and uses the existing install directory from a separate maintenance window. The updater never falls back to Electron releases.

The native channel uses `native-windows-stable` for the signed manifest and `native-vX.Y.Z` for the matching versioned installer. Generate the manifest with `desktop/packaging/sign-native-update.mjs` in an authorized release environment. It uses an explicit signing-key input; CI fixture keys are not accepted by the production client. Do not distribute a new feed before the paired installer, signature, and installed version are ready.

[Windows/Linux QA](https://github.com/shiza2xx/AetherFlow/actions/runs/50400924527) covered signed manifest interoperability with an ephemeral key, offline exact-byte staging, a real GitHub feed check, and Windows process handoff using a harmless fixture. The fixture verified that changed bytes are not executed and the same installation path is handed off. The real native feed has no published signed update yet. Full production acceptance still means a packaged A build sees, downloads, and installs signed B via Settings, then reopens the same saved project. A manual installer overlay is not evidence of that flow.

## Browser-tab shell (internal acceptance)

The native app uses a single top strip: Home and Settings are pinned,
workspace pages open as closable tabs, and tabs can be reordered without
changing the selected model. No sidebar or simulated recent projects.
The Gothic ANSI background, wordmark and wave remain native.

- [Native Linux input smoke](https://github.com/shiza2xx/AetherFlow/actions/runs/50432261465) launched the app in an isolated desktop, opened an OBJ through Workbench, chose Oblique, switched tabs, and verified identical rendered model pixels after return. It also exercised drag order, closing one tab while keeping another open, and changing RU/EN across restart.
- [Internal Windows packaging](https://github.com/shiza2xx/AetherFlow/actions/runs/50432352048) checks normal install/overlay and reopening a saved Character. It is not an authenticated Codex test or a GitHub in-app update.
- Verify packed-map retention separately with a real 3D material fixture. A preserved static OBJ camera does not verify map, animation, or packet state. Model edit/export intent is never carried across tabs merely because inspection stays visible.
- RU/EN currently covers navigation and most top-level actions. Stage-specific instructions, error text, and some advanced dialogs are still mixed. Only display strings change; stored project and operation IDs are not localized.
