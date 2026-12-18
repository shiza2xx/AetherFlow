# AetherFlow Desktop preview (native)

A parallel Rust + GPUI prototype. It does not replace the Electron application
in `app/`, read its settings, write its database, or register integrations.

## Run

From the repository root:

```sh
cargo run --locked --manifest-path desktop/Cargo.toml
cargo run --locked --manifest-path desktop/Cargo.toml -- --review
cargo run --locked --manifest-path desktop/Cargo.toml -- path/to/model.glb
# Optional, isolated workspace (use an absolute path):
cargo run --locked --manifest-path desktop/Cargo.toml -- --workspace /path/to/review
```

On Linux the preview requires X11 and a Vulkan-capable renderer. Linux and
Windows are the only configured targets. It uses the original Obel Mono font;
the build script decodes the existing WOFF2 to OpenType for GPUI. See the font
license in `app/src/renderer/assets/fonts/obel-mono/OFL.txt`.

## Projects and backups

- Normal launch opens the last native project or the **Projects** page. Use
  **New project**, **Open folder…**, or **Open** on an existing row. The
  sidebar and Dashboard identify the active project. Every project owns its
  Characters, Assets, standalone Model Review and all saved revision slots.
- Projects live in separate directories below `$XDG_DATA_HOME/aetherflow-native/Projects`
  (or `~/.local/share/aetherflow-native/Projects`) or
  `%LOCALAPPDATA%/AetherFlowNative/Projects`. **Change projects folder**
  changes discovery and where new and restored projects are created. It does
  not move any existing projects. A native project can be moved or copied
  with the editor closed, then reopened by its folder elsewhere.
- Use **Create backup** for the adjacent app data **Backups** folder, or
  **Back up to folder…** to use an existing directory on another drive.
  Select the resulting `backup-…` folder in **Restore a copy**. The backup
  is portable and each saved file is checked by SHA-256. Restore publishes a
  separate project with a new ID only after all files verify. The backup and
  original are untouched; there is no overwrite or destructive restore.
- Backups contain the catalogs, plans, Notebook, Unity reports and evidence,
  referenced originals, available previews and Current/Candidate/Previous model files. They omit orphaned files,
  exports outside the project, lock files, disposable job folders and
  account data. Backups are manual. The live project uses an exclusive writer
  lease; save files are replaced atomically. Switching is blocked while a
  model operation, project copy or Codex job is running.
- The standalone CLI review remains available via `--workspace` or
  `--review`. Managed project folders are opened through **Projects**, not as
  standalone review directories. No Electron data is imported.

## Planner, Gallery, Notebook and Unity Activity

- **Planner** holds project-local plans, milestones, tasks, dependencies,
  completion checklists and archived tasks. It does not yet start the full
  guided character or asset production route.
- **Gallery** imports PNG/JPEG/WebP/GIF references into reusable concepts.
  A concept can start or reopen a character with its references copied into
  that character's workspace.
- **Notebook** keeps per-project rich notes concealed until revealed; notes
  are stored locally, not encrypted. Project backups include them. They are
  not visible to MCP or the catalog search.
- **Unity Activity** stores local verification reports and before/after
  evidence; reports can be exported as a portable HTML folder. FFmpeg and
  FFprobe are used for video validation and previews. This does not start
  Unity or create gameplay captures by itself.
- **Projects → Copy Project MCP config** copies the native project stdio
  configuration. This is separate from the per-model Review MCP. Agent
  evidence inputs go directly in `unity-evidence-inbox` under the selected
  project; the app copies evidence that it accepts into managed storage.
  Plan/task edits use the revision returned by the latest read.
- [Parity ledger](PARITY.md) records the legacy MCP inventory and what still
  needs a native implementation. Advertised tools are not fabricated stubs.

### Inspect a saved model over MCP

Use `project_get_context` for `projectId` and character card IDs; find the
requested slot and digest in `guided_workflow_get.reviewSlots` (character)
or `asset_get.review` (asset). Then call `viewer_inspect` with `projectId`,
the card `id`, `slot` (`current`, `candidate`, or `previous`) and
`expectedSha256`. It reads only the stored GLB bound to that slot, verifies
the digest, and reports triangle/vertex counts, scene bounds in meters,
primitive parts, materials, embedded images, joint count, and declared
clip names. Detail lists are capped at 32 entries with total counts.
It does not inspect the live camera or playback state, validate clip
playability, act on the scene, or accept a local filename.

### Add references to an existing Gallery concept over MCP

First create the concept in **Gallery**. Copy local reference images into
`gallery-inbox` under the project, then get the concept's ID and revision
via `reference_list`. Call `gallery_import` with `projectId`, `conceptId`,
`expectedRevision` and `files`, e.g. `["front.png","side.webp"]`.
It accepts 1–64 staged PNG, JPEG, WebP or GIF files by basename, copies
the exact original bytes, generates previews, and deduplicates by SHA-256
within the concept. A changed revision is refused; reread it before
retrying. A duplicate-only request leaves the revision unchanged.
Use **Reload** in Gallery to show newly imported images. Backup includes
the accepted files and previews, not the staging inbox. This does not
create concepts, start production, or import arbitrary paths like the
legacy endpoint.

### Unity draft tools

1. Call `task_list` to get any Planner IDs you intend to link, then use
   `unity_report_create` with `name` and optional `summary`, `category`,
   `checks`, `taskIds`, `projectId` and `idempotencyKey`.
2. Manually copy the files to the project's `unity-evidence-inbox`. Call
   `unity_report_attach` with the returned `report.id`, `expectedRevision`,
   and an `evidence` map, for example
   `{"before":"before.png","after":"after.png","beforeVideo":"before.mp4","afterVideo":"after.mp4"}`.
   Use basenames only. The batch fills empty slots atomically; it does not
   overwrite evidence. In conflicts, re-read via `unity_report_list`.
3. Review the draft in **Unity Activity**; use **Refresh** if already open.
   The tools do not select a Unity folder, capture any evidence, export,
   record a draft, or publish anything. Recording is a separate action.

These native tools replace the legacy generic data and path-list shapes
with explicit draft fields and evidence roles. They do not consume legacy
attachment IDs. The existing `unity_report_publish` remains a separate
direct recorded-report intake.

## Native character production

Open a native project and select **Characters → Production route** on a card.
Fifteen legacy stages have file-backed gates. The first seven cover source and
color/depth review, mesh and segmentation handoffs, and separate GLB intake.
Unpack a Tripo ZIP first and select its self-contained GLBs individually.
Previewing a part never changes the regular Model Review Current/Candidate.

At **Prepare component groups**, put Blender 5.3 on your PATH or set
`AETHERFLOW_BLENDER` to its absolute executable path before launching the app.
Run **Inventory components** and export the inventory/template to a folder
outside the project. Compare the named objects in `inventory.blend`, then fill
each `group` in `assignments.json` exactly once. Required group IDs are
`head`, `upper_body`, and `lower_body`; use `hair` / `accessories` or name
additional groups in `groupDefinitions` (e.g. `{"key":"ornaments","name":"Ornaments"}`).
Head and body components cannot share a group. Import the assignment file,
inspect both views of each source, and approve the partition. The bundled
Blender job writes a new packed baseline, FBX groups, and orthographic mesh
guides without overwriting the imports.

At **Prepare texture references**, add and inspect one front/back color pair
for every group. The approved handoff contains separate FBX/guide/reference
packages and a SHA-256 manifest. Uploads and image generation are manual.
Production history is included in portable project backups. Component
regrouping after approval requires reopening the partition, which retains
files but invalidates later inputs.

At **Assembly and head fit**, import one self-contained textured GLB per group
(with an embedded Base Color map; unpack ZIP files first). The local Blender
job requires complete same-winding triangle correspondence and transfers
materials and UV corners without replacing the saved geometry. A renamed or
remeshed return whose correspondence cannot be proven is rejected without
changing the current assembly. Preview the saved BLEND derivative, then enter
a shared head translation/rotation/uniform scale in Blender coordinates, or
make a candidate from the original placement. Each fit starts from the same
verified assembly, not from the previous candidate. Blender reopens the new
file and checks body transforms, mesh geometry, UV/material graphs and
animation data. Inspect the neck from multiple directions and explicitly
confirm. This is a placement and preservation check, not an anatomical solver.
**Export BLEND + reports** writes byte-checked copies and a manifest without
modifying Model Review.

At **Export rig source baseline**, the native app creates a mesh-only FBX
from the exact, approved fitted BLEND. A separate local Blender job opens
both the saved baseline and the FBX. It verifies all named groups and
same-winding triangle positions, excludes rig, weights, materials and
animation from the FBX, and verifies that the local baseline retains the
textures, UVs and corner normals. The geometry report and surface baseline
stay with the project and are included in backups. At **Rig in Tripo Studio**
create a local package containing that exact FBX and a checksum receipt.
Upload only the FBX manually; the app neither submits nor attests a remote
rig. Reopening the fit invalidates the active rig source and package but keeps
their old bytes.

At **Review returned rig**, select the returned binary FBX with one skin
skeleton and its weights. The app matches whole, oriented triangles rather
than guessing between nearby vertices at UV seams; incomplete or ambiguous
correspondence is rejected. It restores the saved materials, UVs and normals
to a new BLEND, then reopens it and verifies its skeleton, weights, geometry,
animation data and surface attributes. The separate GLB preview shows the
rest pose, not a deformation test. Approve the exact candidate after review,
or export the BLEND and audit. External GLB/ZIP returns, automated rigging,
and the remaining production stages are not implemented.

At **Repair textures**, scan the accepted model for standalone packed Base
Color or tangent-space Normal textures. Select a material and replace its
existing map with a PNG of the same dimensions, or independently audit the
original maps without editing. Each replacement gets its own BLEND and
a separate reopen audit. It checks the exact packed PNG and verifies that the
other material graphs, geometry, UVs, skin, bones and animation data are
unchanged. Compare the before/candidate in the same 3D camera, then approve
explicitly. Exports include the BLEND, audit, separate previews and a SHA
manifest. Shared or procedural slots are not changed by this operation.
At **Clean weights**, audit without editing if the approved rig already uses
at most four positive influences per vertex. Otherwise make a separate
four-influence candidate: only over-limit rows are edited, tied weights are
ordered deterministically, and the retained influences are normalized.
A fresh Blender process reopens both files and compares every weight row,
all other geometry and surface data, shader graphs, rig rest state and
animation. The native rest-pose preview and explicit approval are separate
from the numerical audit; this does not prove deformation quality. BLEND,
preview and the audit can be exported as evidence. Final engine export
remains pending.

## Preview scope

- Monochrome dashboard, persistent ANSI wordmark and Gothic cathedral header.
  Both are drawn by GPUI as snapped glyph strokes. The cathedral is an editable
  grid of two-tone glyph cells in four physical sizes, fitted offline to
  the approved UI mockup by `tools/fit_ansi_scene.py`. The wordmark is fitted
  from shaded Obel Mono outlines at runtime. No source pixels or raster
  texture are loaded at runtime for either graphic.
- Monochrome ANSI shade density flows under the content without digits or
  letters. The sidebar, cathedral and 3D surface keep their layout while
  navigation and dock tabs ease in. Tools opens immediately; animated shade
  blocks indicate real work only. **Settings → Motion** or **--reduce-motion**
  keeps the gradient static and turns off transitions.
- PNG and multi-resolution ICO in `assets/`, rendered from the ANSI grid
  sampled from the original AetherFlow dark icon. The ICO is configured as a
  resource for Windows-native builds.
- Model Review opens a self-contained glTF 2.0 binary (`.glb`) using
  **Import model**, file drop, **Open path** or the startup path argument.
  The Linux system picker uses the desktop portal; the in-app path field is a
  fallback on desktops without that portal.
- GLB preview shows the default scene and initial skin/morph state. Front,
  Side and Back are orthographic. Drag to orbit, Shift-drag to pan and scroll
  to zoom. Fit returns to the default framing. Material, Clay and Wire share
  depth testing. The software renderer works off the UI thread, uses a reduced
  render size during drag, and refines the image when drag ends.
- The material preview uses glTF core base color, roughness/metallic,
  normal/occlusion/emissive textures, and opaque, cutout and sorted blend
  modes. Lighting is approximate; this is not a match for Blender's lighting,
  glTF material extensions or complex transparency. This slice supports
  self-contained triangle GLBs with UV0 and embedded PNG/JPEG, up to 384 MiB
  and 750,000 triangles with a decoded texture limit. No glTF external
  resources, compressed geometry, animation playback or rig editing.
- The review workspace starts empty. The first valid GLB becomes **Current**.
  The next is a **Candidate**. Switch between them in Versions to compare at
  the same camera and scale. **Accept candidate** makes it current and keeps
  the old current as **Previous**. **Keep current** dismisses the candidate
  without changing current. **Restore previous** swaps the two accepted slots.
  Pending candidates cannot be silently replaced by another import.
- Files are copied into local content-addressed storage. Restarting opens the
  saved current model and keeps any pending candidate. **Export current GLB**
  copies the exact accepted bytes without replacing existing files. Originals
  are never edited. There is no project migration, detailed history browser
  or automatic file cleanup yet. Characters and Assets each provide their own
  per-card review workspaces.
  Default **standalone** review data: `$XDG_DATA_HOME/aetherflow-native/review` (or
  `~/.local/share/aetherflow-native/review`) on Linux and
  `%LOCALAPPDATA%/AetherFlowNative/Review` on Windows. Use another absolute
  directory with `--workspace` for a disposable test or isolated review.
- Read-only OBJ geometry import is still available (up to 25,000 triangles).
- Tools lists the scoped Model Review MCP actions and can copy local client
  setup. Automatic Electron migration and the full guided production routes
  are not connected.

`cargo test --locked --manifest-path desktop/Cargo.toml` runs parser, sparse
accessor, rendering and non-overwriting export tests, not the old app or Unity.
The private Atelier R16 asset is not in this repository. An optional integration
test can use a local copy set in `AETHERFLOW_ATELIER_R16`:
`cargo test --locked --manifest-path desktop/Cargo.toml workshop_atelier_r16 -- --ignored --nocapture`. The vendored
xattr compatibility fix maps Linux/Android's missing old ENOATTR alias to
ENODATA for the GPUI dependency; it leaves other OS behavior unchanged.

## Codex review (first slice)

The **Codex** tab sends one review note per disposable job. Starting a real
job uses the installed local Codex CLI and its local sign-in; the app never
asks for credentials. If there is no account, it stops before starting a turn.
Use `--codex-bin <absolute-path-to-native-binary>` when the CLI is not on
PATH (on Windows, point to `codex.exe` if PATH only provides an npm wrapper).

**Check connection** (or `--probe-codex`) starts App Server over stdio with
a clean temporary profile and checks the handshake and local account state.
It does not sign in, refresh credentials, or send a model turn.

For offline workflow testing, launch with `--mock-codex <absolute-fixture.glb>`
and an isolated `--workspace <absolute-test-directory>`. The Offline Test
banner and **Run test** action use a protocol double. It streams canned text
and returns the provided fixture. It never authenticates, talks to a model,
or edits the fixture. The test notes `mock:fail`, `mock:no-file` and
`mock:wait` exercise failure, missing output and cancellation respectively.

A job receives a copy called `input.glb`; the only imported output is a valid
`candidate.glb` in that job. Approvals and shell network access are disabled
for this slice. No automatic acceptance: the result is validated and staged
in **Candidate** while **Current** remains unchanged. Saved review notes
do not resume a real server thread. No genuine model edit was performed
during the offline test.

## Character Production chat

**Production chat** in a character's Production route is separate from
Model Review. Opening a character only reads its private header. The
first native adapter targets the exact Linux x86-64 Codex CLI
0.172.0-alpha.2 binary pinned in the source; select that executable with
`--codex-bin /absolute/path/to/codex`. Windows is not supported by this
adapter yet. CLI upgrades are refused rather than silently taking over
existing bindings.

**Start metadata-only session** makes a private profile directory if
needed, then checks the account and workspace before asking for a
persistent empty thread. It saves the binding only if a fresh App
Server can find and read the same thread. A signed-out profile, a CLI
without stable workspace routing, or an empty thread that cannot be
read back after restart fails closed, without sending a model prompt.
This does not use or copy your regular Codex profile. For an authorized
integration test, the profile can be provisioned independently with
the official CLI login flow using its own `CODEX_HOME`:
`<native-app-data>/production-sessions/<project-id>/<character-id>/profile`.
The app keeps only the account/workspace fingerprint in its header and
does not read credentials or bring the binding into project backups.

**Check saved session** reads metadata only. After checking, explicitly
write and send a note to continue: the app resumes by the original
thread ID, verifies the read-only policy and idle state, and submits
only the typed note. A related fork, a changed provider, a changed
workspace, or an active session never falls back to another chat.
Sending a real note can use quota. A missing or ambiguous reply does
not trigger automatic retry. This control does not load a historical
transcript into the interface, edit project assets, or advance the route.

On the current **Source artwork** step, the composer also offers **Send
with Source context**. This explicit action snapshots the active
Character's ordered original art, quoted brief, any enabled current
reference plan, and the two selected Source skill closures. The retained
private request is addressed by the SHA-256 of its exact manifest. An
unchanged request reuses the same folder; a missing, substituted or
damaged member in an existing folder prevents sending rather than being
silently repaired. Other steps still send plain notes.

For an explicit Source send, AetherFlow accepts a context acknowledgment
only in the authoritative final text of the exact completed Codex turn.
The acknowledgment must match the one-time send ID, the request SHA-256,
and both selected skill closure hashes. An older response cannot
acknowledge a repeated send of the same request. The private receipt is
separate from project state; a reply without a matching acknowledgment
keeps the draft and is not retried automatically. This is a declared
acknowledgment, not proof that the model inspected artwork or followed
instructions. It does not import, approve or advance anything.

With **Use a reference plan** enabled in Source, **Draft reference plan
with Codex** explicitly requests a new analysis of the verified artwork.
It attaches the verified PNG, JPEG or WebP originals in their saved order,
and does not require a previously saved plan. A plain Markdown draft is
offered only after its exact turn acknowledges the request and its nine
sections pass the native plan validator. **Review returned plan** opens
it as an unsaved edit without replacing an open manual draft. The
existing **Save new version** and separate **Continue** are still the
only actions that save and advance. An acknowledged, validated draft is
retained with the exact request, thread, turn and content hashes in app
private storage. After a restart use **Find returned reference plans**
and select the exact draft; it does not start Codex. Stale, foreign or
damaged drafts do not replace the active plan or an open manual edit.

On the active **Color and depth views** step, each empty Color slot can
explicitly **Ask Codex for prompt**. The private request binds that exact
head/body view, source artwork, any current plan and applicable Head
hair mode, and the same-part current Color anchor used by the existing
manual prompt path. A pending anchor is identified as pending, not
accepted, and Depth is never substituted. The answer is a text
suggestion; this action does not save a prompt, submit or accept an
image, or advance the stage.

For an empty **Depth** slot, **Ask Codex for prompt** is available after
the matching Color direction has been imported. The checked conversation
receives that exact verified Color candidate first and the bundled
grayscale example second. The example is not a character reference.
An unverified or replaced parent blocks the send. This is a text-only
suggestion; saving and reviewing prompts and importing images are
separate actions.

On **Prepare texture references**, **Ask Codex for prompt** can target one
empty side of the selected group. The request pins that partition and
group geometry and attaches the verified originals, both mesh guides
for that group, and accepted same-part Color views. The result is one
text suggestion for the chosen side, not a UV unwrap or texture. Changing
the group or replacing any input does not redirect or save the request.

Test status: the production path has a protocol-fixture proof, not a
signed-in stock acceptance run. The signed-out stock check does not
prove that the pinned CLI can persist an empty thread or resume a real
account on this host. Manual prompts remain available.

## Model Review MCP

The application can serve the three tools over local stdio using
`aetherflow-desktop --review-mcp /absolute/path/to/review-workspace`.
**Tools → Copy Codex MCP config** copies the equivalent configuration for the
workspace you opened. Open a trusted workspace and add the configuration only to
clients you want to have these review permissions. There is no network listener,
account login, shell tool, or generic filesystem API in this MCP server.

1. `review_selection` reports the last selected saved GLB revision (Current,
   Candidate or Previous). It has no read access to unrelated paths.
2. `review_checkout` makes a job-local copy. The client can work with the
   returned `input_path` and write its result at the returned `output_path`.
   Paths are outputs, not tool arguments. Outside an integrated Codex job the
   temporary exchange is scoped to the current MCP connection.
3. `review_stage_candidate` validates that exact result before staging it.
   It refuses paths supplied as arguments, symbolic links, invalid GLBs,
   unchanged output, another candidate already pending, or a stale Current
   revision. Only a checkout made from Current can stage. The app picks up
   a staged candidate without changing Current.

A real integrated Codex job is configured with the job-scoped variant of the
same server. In that scope the tool validates the output only; the desktop
imports it after the turn completes successfully. The tools do not expose an
accept operation or the workspace index to that job. **Accept candidate**
remains a UI action in AetherFlow. Offline checks need no Codex account.

## Characters

**Characters** owns a small local catalog. Create separate cards, add PNG,
JPEG or WebP references, and move between References, Model and Review.
Reference originals are copied into each card; the catalog uses separate
monochrome thumbnails. The workflow list is collapsed by default, and
the selected card and stage are restored after restart.

Each card has its own existing GLB review workspace and independent
Current/Candidate/Previous slots. The compact, fixed **Continue work** button
resumes the exact saved Production route if present. Cards without a saved
Production route retain standalone Model Review and its pending candidate.
Where both workflows exist, **Model Review** is a separate action.
Approve the initial current model in Model Review; accepting a candidate
approves that specific version. Once references exist and the current model
is approved with no candidate pending, **Export current GLB** is available
beside Current directly in Characters. It copies the accepted bytes without
overwriting an existing file or changing the selected workflow stage.
The original native standalone review is not migrated into the catalog.
No Electron migration or installer is included.

## Assets

Open **Assets** and use **Import GLB** (or drop one GLB on the gallery) to
create a new card. Filter by **Props** or **Modular**, or use the card's
category control to reclassify it. Import uses the active category filter;
**All** defaults to Prop. The name comes from the source filename.
Selecting a tile opens a compact static preview and a collapsed workflow
beside the gallery. Close the card for a full-width gallery.

**Continue work** opens the same Model Review used by Characters. Import a
candidate from that screen, switch versions at the same camera and choose
Accept or Keep. The Codex and Tools tabs use only that asset's workspace.
A new asset's initial Current needs explicit approval; accepting a candidate
approves that revision. **Export current GLB** then appears next to Current
in the card without any reference-image requirement. A pending candidate
hides export on its own card only. Native assets are stored in `assets.json`
and `assets/<id>/` under the selected workspace. This card gallery does
not assemble scenes, import batches, or edit pivots; exact-copy export
retains the GLB's original node transforms and pivots.

In [Asset Studio](PARITY.md#asset-studio-job-drafts-and-local-creation),
open **Geometry → Shared prop model** after accepting the current grouped
sheet. **Choose shared GLB** or drop one local GLB to queue a whole model
for manual review. The same local Blender 5.3 check applies; no inbox or MCP
step is needed in the desktop. After Accept, **Prepare component
mapping** previews a checked request for that source. **Copy mapping
request** copies text only; review and separation remain separate.

Separate [Asset Studio jobs](PARITY.md#asset-studio-geometry-build-local-foliage-cards)
can build local foliage from four accepted alpha views in Geometry.
Humans review the atlas and the cards separately; only two Accepts on
the same current pair make it active. Assembly and export require that
exact verified pair. A foliage delivery contains the loose original
atlas and manual Unity material instructions, not an automatic import.

## Porting handoff

See [the remaining port roadmap](PORTING-ROADMAP.md) for what still needs to
be built and checked before replacing Electron.
