# Rust desktop parity ledger

Source of truth for the Electron side: `app/src/main/mcp.ts`, the tool
registry. This file tracks complete behaviors, not placeholder buttons or
tool names alone. The Rust client remains separate from the Electron app,
which stays usable until its replacement has passed the acceptance scenarios.

## Current batch

- **Planner:** local plans and milestones, tasks, dependencies, subtasks,
  checklists, status, priority, progress, dates, filters, archive and restore.
  A task can link to one explicitly selected existing character in the same
  project and open that card’s saved Production route. Closed, archived, or
  blocked tasks and unfinished prerequisites prevent the handoff. No new card,
  stage change, or agent session is started. To edit one existing milestone,
  call `plan_update` with the exact plan `id`, board `expectedRevision`
  and `data.milestones: [{id, ...changed fields}]`. Get the IDs and board
  revision from `plan_list` or `plan_get_context`. Patch name, due date,
  priority, integer progress (0–100) or the explicit dependency list;
  omitted fields stay unchanged. Only same-plan milestone dependencies
  are accepted, cycles are rejected, and incomplete requirements block
  completion. Send `data.appendMilestone: {name}` separately to add an
  unstarted milestone without replacing the list. Stale requests fail.
  Keep task membership on the task: set `data.milestoneId` with the exact
  task ID and current revision in `task_update`. The task must already
  belong to that milestone’s plan (or be assigned to it in the same
  edit). Native milestones do not store a duplicate Electron-style
  `taskIds` array. Reopen `plan_get_context` to verify task membership.
  None of these changes launches an agent or starts production.
- **Unity Activity:** project-local drafts and verification reports,
  before/after evidence, image/video checks, evidence revision history,
  native previews and portable HTML. Test against local fixtures; this does
  not connect to a running Unity editor or confirm game changes.
  `unity_report_list` matches the report title or summary, as in Unity
  Activity, before applying `offset` and `limit`. This is a read of the saved
  project index, not a search of paths, media, or all legacy serialized
  record fields. It does not open Unity or write files.
- **Notebook and Gallery:** project-local notes/editor and concept images;
  compare private notes, direct Gallery-to-production paths and media
  limits against Electron separately. Project backups include Notebook notes;
  they are never exposed by the native project MCP. Do not share a backup
  containing notes unintentionally.
- **Gallery → Assets:** choose an image in a live concept, then **Attach to
  asset…** and select an existing native card. Only the displayed image
  is linked; exact source and preview checksums are recorded, duplicate
  image hashes are ignored, and stale snapshots are refused. The card can
  browse its attached previews. The original and preview share project
  storage and remain in backup even after detaching the image from the
  concept. Model review and stages are unchanged. `asset_get` exposes the
  stored reference metadata, not an upload path or a write action.
  The native Gallery's Composite / Prop Set actions use the exact selected
  concept image to create an Asset Studio draft at Source. This is not a
  legacy job import.
- **Native manual prop job:** start from an attached Gallery image on an
  existing Prop card, enter a title and goal, and reopen it under **Manual
  prop jobs**. The job pins the exact image and target Current SHA-256;
  selecting another image or an identically named card does not rebind it.
  **Export manual handoff** creates a new local folder with the byte-exact
  image and `handoff.json` (project, card, job and baseline IDs). A changed
  Current, pending Candidate or mismatched file blocks export. **Return
  GLB…** explicitly stages a validated self-contained static model in
  Candidate, never Current or Previous. The source, job and baseline IDs
  are stored in the same review manifest as Candidate and survive reopen
  and backup. A repeated filename does not choose the target; a pending
  Candidate must be resolved. No generation, automatic approval or legacy
  asset-job tool runs.
- **Native project MCP:** use **Projects → Copy Project MCP config** or
  `aetherflow-desktop --project-mcp /absolute/path/to/native-project`.
  The process is scoped to the explicit project. The tool list is generated
  exclusively from registered handlers. The separate Review endpoint still
  provides selection, checkout and candidate submission; acceptance stays manual.
- **Review archive UI:** on an open native character or asset, **Archive**
  lists displaced accepted versions. Choose a row and explicitly confirm
  **Use as candidate**. A pending candidate, changed card or Review, or
  invalid archived bytes blocks staging. A valid version opens in the
  ordinary 3D Candidate view without replacing Current, Previous or the
  archived copy, changing the card's approval, or preparing an export.
  **Keep current** leaves that archival entry intact; only the separate
  **Accept candidate** decision promotes it. Nothing is re-imported or copied.
- **Native Review read-only MCP:** `review_list_versions(projectId, id)`
  returns up to three saved slot bindings in Current/Candidate/Previous order
  and a distinct `archived` list, newest displaced version first. Digests are
  recorded, not verified. On **Accept Candidate**, the old Previous drops
  into this card's archive in the same manifest update. It keeps at most 16
  distinct versions outside Current and Previous; the oldest link drops
  at capacity, without deleting its blob. **Keep Current** does not register
  a rejected candidate; **Restore Previous** still swaps the two active
  accepted slots. Older native manifests have an empty archive; existing
  unbound objects are not scanned or reconstructed. The archive is about
  Review decisions only, not production approval, export readiness or job
  provenance. Portable backup/restore includes and verifies registered
  archival GLBs, not rejected or unbound copies.
  `review_get_manifest(projectId, id, slot, expectedSha256)` supports
  `slot="archived"` for an explicitly registered digest, without falling
  back from a mismatched live slot. It streams the managed object's SHA-256
  (up to 384 MiB), then rechecks the project, card, binding and file. It
  returns the verified digest, byte count and recorded GLB format, not a
  parse/geometry check, paths, or provenance. Both calls ignore the active
  project/card and never change selections or write files. The query requires
  a connection bound to the explicitly named project.
- **Stage one native color view:** use `guided_workflow_get(id)` for the
  project ID, exact route revision, `colorViewReturn.expectedSourceSha256s`
  (in saved order) and `colorViewReturn.emptySlots`. Copy one ordinary file
  directly into the project's `production-image-inbox` and compute its
  SHA-256. Call `guided_color_view_stage(projectId, characterId,
  expectedRevision, expectedSourceSha256s, slot, fileName, expectedSha256)`.
  Only an empty native head/body color view slot in active `views` accepts
  an input. The original PNG, JPEG or WebP bytes must match the name and
  SHA-256, decode under the same production limits (32 MiB, up to 8192 on
  either axis and a decoder allocation limit), and come from the opened
  project-local regular file. Source digests pin the saved source list;
  this operation does not rehash the source artwork. It stores one
  managed version for human review, never changes selection, accepts a
  result or advances the route. No depth, batch, correction or legacy
  artifact ID. Inbox files stay in place and are not backed up. After a
  lost response, inspect the saved route; a stale revision or an occupied
  slot is refused even for the same bytes.
- **Stage a color/depth view batch:** the same active `views` route
  exposes the ordered source digests, empty color/depth slots and
  limits under `viewBatchReturn`. Call
  `guided_view_batch_stage(projectId, characterId, expectedRevision,
  expectedSourceSha256s, views)`, where each item contains exactly
  `slot`, `fileName`, and `expectedSha256`. All 1–8 inputs must pass
  the existing per-file rules and a 64 MiB total encoded-byte limit.
  Depth uses the native non-flat grayscale check, not an assessment of
  geometric accuracy. Each Depth is bound to the exact managed Color
  version for the same part and face. Supply that Color first or in the
  same batch; item order inside the batch does not matter. Only one
  decoded image is held at a time; the
  original encoded bytes are retained until commit. Unique empty targets
  publish as one route revision; any validation failure leaves the route
  and objects unchanged. Interrupted disk I/O may leave unbound
  content-addressed blobs, not partial slot assignments. No replacement,
  acceptance, stage advancement, or legacy asset registry is involved.
- **Import a downloaded binary FBX manually:** the head/body slot in
  **Receive head and body** or **Review segmented models** accepts a local
  FBX via Import, By path, or drop. Blender 5.3 opens a bounded binary FBX
  without resolving any external image paths, derives a self-contained
  GLB, and checks the named mesh parts, triangle counts, world bounds,
  UV layer counts and material assignments after reopening. The exact
  original FBX and derivative are bound to that slot version and backed up;
  the other slot and stage approval stay unchanged. PNG and JPEG images
  must be embedded. Rigged/animated FBX is handled by the separate rig
  return path. This does not resolve FBX sidecars.
- **Direct OBJ into a mesh slot:** select or drop the OBJ itself into the
  intended initial or segmented head/body row. Keep its local MTL and referenced
  PNG/JPEG base color maps with the OBJ. The app preserves the original files
  and their relative paths in the mesh-version record and backups; it previews
  a self-contained GLB with checked geometry and exact embedded base-color maps.
  Separate approval is required. Unsafe or missing files, unsupported MTL map
  options and extra map channels fail without changing the saved route. OBJ
  inside ZIP is not covered by this path.
- **Direct glTF into a mesh slot:** select or drop the local glTF 2.0 JSON
  itself and keep its referenced relative BIN and PNG/JPEG files beside it.
  The app packs bytes into a self-contained GLB without remeshing or texture
  re-encoding. It retains original JSON and dependency paths/bytes per version
  and includes them in backups. Geometry, material/texture indices, and
  supported extension data stay in the packed file. The native viewer does
  not necessarily render every optional material extension. This path does
  not cover data URIs, compressed/unsupported extensions, or glTF inside ZIP.
  It never follows remote or escaping paths, and stage approval remains manual.
- **Recover a prior manual mesh-slot version:** choose **Versions** on an
  active head/body row in Receive head and body or Review segmented models.
  Use an older version to make it the current, unapproved candidate without
  reimporting it. Linked FBX/OBJ/glTF originals and GLB are checked and retained
  without copying model bytes; the chosen history entry is recorded. Reopening
  a prior stage still invalidates later versions outside the active lineage.
  The same eight-revision limit applies. This is separate from Review Archive.
- **Reject an active manual mesh candidate:** use **Reject model** on
  its head/body row. The rejected version and original files stay in
  Versions and backup, but the row has no active candidate and the stage
  cannot be confirmed until a model is imported or restored. There is no
  automatic fallback. Reject is unavailable on the eighth revision so
  the stage cannot be stranded without room for a replacement.
- **Import a manually downloaded ZIP in the character window:** in
  **Receive head and body** or **Review segmented models**, select
  **Import** on the exact head or body row, or drop one file on that row.
  **By path** uses the same importer. One eligible GLB or binary FBX is
  imported into that row; for several models the user picks the exact
  entry path or cancels. An FBX uses the same checked conversion as a
  direct FBX and retains its exact original bytes. Other rows and stage
  approval stay unchanged. ZIP can be in Downloads or another selected
  local folder, not the MCP inbox. No MCP connection, Tripo account or
  manually extracted folder is required. Windows cutover check: using the
  exact installer and a disposable Character, import a local ZIP from
  outside the project, select an exact nested member if there are multiple,
  then check the other row and approval are unchanged, the texture remains
  visible after reopening, and the original bytes survive native backup
  and restore. Supported ZIP subset: ordinary
  Stored/Deflate, self-contained GLB or binary FBX with embedded PNG/JPEG,
  without external sidecars, encryption, or ZIP64. Separately, the MCP
  inbox ZIP commands below support an exact two-slot pair of GLB and/or
  static binary FBX members. Neither route accepts loose glTF inside ZIP.
- **Stage one exact local mesh:** `guided_mesh_slot_stage` assigns a
  self-contained GLB, static binary FBX, or loose OBJ from `production-model-inbox/` to an
  explicitly named currently empty mesh slot (including a rejected one),
  in Receive head and body or Review segmented models. Get the project/card,
  revision, exact reference hashes and eligible row keys from
  `guided_workflow_get` → `meshSlotReturn`; send those plus `slot`,
  `relativePath` and `expectedSha256`. For OBJ, also send `objManifest`, the
  exact OBJ basename and used MTL/texture paths relative to the inbox with
  their original SHA-256 values. The original OBJ and its pinned sidecars are
  retained separately from the converted GLB. The app checks the same source before
  publishing one version, leaves the inbox and other row alone, and does
  not replace, approve or advance. This is the one-file portion of the old
  register-and-submit workflow, not an arbitrary-path artifact registry.
- **Stage an initial or segmented mesh pair:** for active `receive-mesh` or
  `receive-segments`, read the
  project ID, revision and `meshPairReturn` from `guided_workflow_get(id)`.
  Put two distinct self-contained GLBs, static binary FBXs or loose OBJs in
  `production-model-inbox`. The formats may be mixed.
  An OBJ input also requires its exact `objManifest` with original and used
  sidecar SHA-256 values. Each original converted source is tied to its
  own derived GLB in the same publication.
  Call `guided_mesh_pair_stage(projectId, characterId, expectedRevision,
  expectedSourceSha256s, head, body, expectedStage)` with `fileName` and
  `expectedSha256` for each input and the complete saved source digest
  list in order. Set `expectedStage` to `receive-segments` for segmented
  returns; omitting it keeps the command on `receive-mesh`. Both slots must
  be empty. The combined encoded input
  is limited to 192 MiB; each verified file is parsed in turn by the
  normal native production importer. Original bytes are published in one
  route revision, or neither slot is published. A disk interruption may
  leave unbound objects, not a partial slot assignment. The inbox is
  unchanged and excluded from backup; registered files are included.
  The user chooses each role and still reviews and continues manually.
  The raw pair command does not read ZIPs, check
  provider origin or anatomy, or change Model Review or current selection.
- **Stage an initial or segmented pair directly from one ZIP:** bind the same project,
  card, revision and ordered source digests, and pass an `archive` with
  `fileName` in `production-model-inbox` and `expectedSha256`. Set
  `expectedStage` to `receive-segments` for segmented slots; otherwise the
  default remains `receive-mesh`. Call
  `guided_mesh_zip_list` to discover exact GLB and FBX entry names without
  decompressing or saving them. Call it with `entryNames:[headName,bodyName]`
  to read just those two members and obtain their size, CRC validation
  and SHA-256, with no GLB preview or import. Then
  `guided_mesh_zip_stage` takes `head` and `body`, each with the exact
  `entryName` and `expectedSha256`. Static binary FBX uses Blender and
  preserves the selected original separately from the derived GLB. The
  archive container itself is not retained. Both slots are
  registered in one route revision; the ZIP is never extracted to
  the filesystem. Only ordinary single-disk Stored/Deflate ZIP with
  ASCII names and a maximum of 128 members is supported. Archive size
  and total expanded selected bytes are each limited to 192 MiB.
  Unsafe/duplicate names, links, encrypted entries and ZIP64 are refused.
  Entry hashes are not provider verification; no slots are auto-approved,
  no file is chosen implicitly, and Windows/live Tripo were not run.
- **Verify a saved Rig handoff:** use `guided_workflow_get(id)` for the
  current route `revision` and recorded `savedRigHandoff.receiptSha256`. Call
  `guided_rig_handoff_verify(projectId, characterId, expectedRevision,
  expectedReceiptSha256)` for that exact active receipt. It streams the
  checksums of the managed recipe and mesh-only FBX and confirms that the
  recipe matches the route's saved fit and partition. It does not open an
  output directory, submit anything, analyze the FBX, or check a returned
  rig. The receipt is still discoverable after the last stage; it is not
  usable after a new revision or a source-reference change. Reopening an
  earlier stage does not make an older on-disk receipt active again.
- **Verify an active saved rig return:** use `guided_workflow_get(id)` for
  the route `revision` and recorded `savedRigReturn.auditSha256`. Call
  `guided_rig_return_verify(projectId, characterId, expectedRevision,
  expectedAuditSha256)`. This requires the active returned-rig selector,
  not just an earlier genuine digest. It verifies the managed handoff
  receipt, returned FBX, restored BLEND and audit bytes, then checks the
  audit's exact relationship to the return, fit baselines and preview
  digest. The preview is recorded as rest pose; its bytes are not checked
  by this tool. Saved approval and recorded counters are reported
  separately from unverified deformation quality. Neither provider nor
  Blender/Unity is contacted. This does not replace the legacy independent
  validation runner or cover other workflow stages.
- **Verify an existing character preview:** use `guided_workflow_get(id)` for
  `savedPreviewStatus.arguments`. In Receive rig and Texture repair, the
  read-only status checks the exact active BLEND, saved GLB and matching
  returned-rig/accepted Workbench/texture-repair proof. A pending
  Workbench correction never replaces the active source; missing or
  tampered files fail instead of substituting an older GLB. This checks
  saved bytes, not a live preview, deformation, or legacy job identity.
- **Unity MCP evidence:** place inputs in that project's
  `unity-evidence-inbox` folder. This is staging, not backed up; uploaded
  report evidence is copied to managed media and backed up. For an external
  Unity project path, first save that path in a report in the UI. Neither
  endpoint launches Unity. Planner API uses native project-bound IDs and
  requires the latest board revision for writes (including link changes).
  Native `task_link_character` takes `projectId`, scoped task `id`,
  `expectedRevision`, and an exact local `characterId` (or null to unlink).
  `plan_get_context(kind="task")` returns the link in `target.data.characterId`
  and a separate `productionBlocker` when the task cannot hand off. Use
  `guided_workflow_get` for the character’s saved stage, not to launch it.
  In the task inspector, **Link concept…** selects an exact active Gallery
  concept and **Open in Gallery** goes to that card. The link can coexist
  with a character link and does not change task/review state. An archived
  or missing card is labeled and never replaced by a name match.
  `task_link_concept` requires `projectId`, scoped task `id`, board
  `expectedRevision` and an exact local `conceptId` or null. Task context
  returns `target.data.conceptId` and a separate `conceptLink` state.
  **Choose source…** pins one exact image from that concept and verifies
  managed original and preview. **Verify source** rechecks both and is
  independent of task prerequisite status. Detaching the image from the
  linked concept invalidates the pin even if another concept retains the
  same bytes. Renaming a concept does not invalidate its images; changing
  the link clears the pin. Native `task_pin_source` checks the board and
  concept revisions; `plan_get_context` reports `productionSource`
  separately from `productionBlocker`. In the UI **Use source & open
  production** verifies the exact active linked concept, pinned source and
  explicit existing character against the current board and prerequisites.
  The exact bytes become one character reference if needed; retry reuses it
  and opens the saved stage, with no stage completion or Review changes.
  The operation refuses a different source once the route has frozen its
  inputs. If no character is linked, **Create character from source…**
  asks for a name and separate confirmation. It creates a new card with
  one exact reference and opens Source artwork without accepting it. The
  card's creation receipt makes retries recover that exact card if saving
  the Planner link was interrupted. Existing same-name cards are not used.
  Native `task_prepare_character` is the attach-only counterpart for an
  existing linked card. It requires `projectId`, scoped task `id`,
  `expectedRevision`, `characterId`, `conceptId`, `conceptRevision`, and
  the exact pinned `imageSha256`. It returns `referenceAdded`, board and
  saved route revisions, completed stage count and the next saved stage
  (null when finished). It never changes active selection, the task,
  Review, or route progress. Neither path launches an agent.
  Native `plan_start` covers explicit whole-plan Character resume
  (`kind: plan`, `intent: character`, `mode: resume`). Send the exact
  plan ID as `id`, a selected member's `taskId`, plus the same project,
  revision, Character and Gallery pins used by `task_prepare_character`.
  It checks prerequisites across the plan, then prepares only that
  task's already-linked Character without changing the saved stage.
  With `intent: asset`, send only the exact `assetJobId` alongside the
  project, plan, task, mode and board revision. This read-only branch
  verifies the saved task-to-job receipt and retained source, then
  returns the active job's saved stage. An archived or damaged job is
  refused, not substituted. No current Gallery pin is needed for an
  Asset Studio resume. With `intent: character`, `mode: create`,
  replace `characterId` with an explicit `name` for one unlinked task.
  The native Planner receipt binds the confirmed Gallery source to the
  new card and recovers that card if saving its task link is interrupted.
  A completed creation requires a fresh read and explicit resume rather
  than creating again. It does not change the active character or create
  links to sibling tasks. With `intent: asset`, `mode: create`,
  supply `name`, `assetMode`, `target` and the exact Gallery PNG pin.
  The native Planner receipt creates one linked Manual draft in Source.
  Use explicit resume after creation; another job is not substituted.
  No branch approves anything or starts a session. Task-only actions
  are unchanged.
  Gallery reads/updates native concepts; asset reads return native cards
  and review slots, not the Electron artifact catalog. Passing an
  unsupported field is an error, not a silently dropped change.

### Planner task to Asset Studio

For the selected task in the current managed project, link a Gallery concept
and pin one **PNG** and its verified preview. Choose **Prepare Asset Studio job**.
The confirmation shows that exact concept/image and preview, prefills the job
name and brief from the task, and requires a deliberate **Composite** or
**Prop Set** choice. Adjust the name or brief if needed, then choose
**Create linked Asset Studio job**. A missing, damaged or no-longer-current
Gallery source, a changed task or unfinished dependency prevents creation.
Archived, closed or blocked tasks cannot create a new draft.

Confirmation creates one **Manual** job at Source with a verified
job-owned image copy and preview; it does not accept the source. The link
and its admission receipt are committed with that draft in the same Asset
Studio index. The receipt binds the exact task and job IDs, mode, original
concept and image/preview digests, and the confirmed request. Planner and
Gallery records are not rewritten. Resubmitting the same prepared
confirmation returns the original job ID if its archive state has never
changed; changed input cannot attach to another job or create a second
linked one. If navigation changes during a save, a committed draft remains
discoverable without redirecting the new view.

**Open linked Asset Studio job** reopens only that saved ID and stage.
Even a task in Planner Archive can open its existing link if the linked
job itself is active. If the job is archived, Planner shows its exact
linked ID and asks you to restore it in Asset Studio, without offering
Open or a replacement. After restore, use **Check link again**, then
**Open linked Asset Studio job**. Open verifies the job’s current owned
source/crop and checks the live task and project again; it does not
consult the old Gallery file.
Later edits, archive or damage to the Gallery source do not invalidate an
already copied, intact job. A damaged job-owned copy or invalid link is
reported without substituting another job or image. Opening verifies
retained status without opening model previews, exporting photos or
opening folders automatically. Portable backup keeps the link and owned files
with the task; a restored project uses its own project identity.

This native UI handoff is offline and task-local. The separate scoped
`plan_start` read cannot create, replace or open arbitrary jobs. Neither
path launches Codex, Blender, an image provider or Unity. Later job
actions and approval remain separate.

Six independent headless Linux GPUI checks exercised both modes and the
confirmation at 1040×650. A separate process and a portable restore with
a new project ID reopened the same job in Composition with its saved crop;
an archived task could only reopen its link. A late Gallery revision even
with unchanged PNG bytes, a wrong preview, and a damaged job-owned copy
were refused without adopting a same-name job. A neighboring human-approved
scene and its files stayed intact. Opening Character Production retired the
unconfirmed form and prevented a late redirect: before the save there was
no linked draft; after the save, explicit Open returned to that one draft.
Seven focused checks also passed, including a real local Project MCP
stdio read of the saved job. No Blender or live provider was called;
Windows and Unity were not tested.

### Manual Prop batches

**Assets → Prop batches** groups 2–8 saved manual jobs, at most one per
existing card. Membership pins card ID, job ID, source image hash and
baseline Current hash. **Export handoff batch** verifies every member
and publishes one new directory only if all pass; a pending Candidate,
changed baseline or damaged image blocks the whole batch. Each numbered
card folder contains its exact image, single-job manifest and separate
`return/` directory. The top-level `batch.json` maps each exact card/job
to its inputs and suggested return path. Return still uses each existing
manual job; files are not watched or autoassigned. This differs from
published Asset Sets, which freeze finished output models, and does not
port the legacy prop-set/composite generation and segmentation system.

**Check return folder…** reads a selected exported folder and compares its
map, each handoff and original hash to the saved batch. It only inspects the
fixed per-card `return/model.glb` paths and validates static, self-contained
GLBs. It shows missing, invalid, blocked and ready rows separately, and flags
identical returned bytes across ready slots. The scan itself does not import or
modify revisions. **Review submission…** shows one card/job and the full
scanned SHA-256. **Submit one Candidate** rechecks the exact project and verifies the map, handoff, pinned reference,
baseline and opened GLB before staging only that file. New duplicate return
bytes, unsafe links, changed data or a pending Candidate make the confirmation
fail closed. On success the desktop opens the saved Candidate for 3D review;
Current and Previous remain as they were. This manual return-folder flow is
native UI only; the scoped MCP mappings below do not read these folders.
No bulk submission or automatic approval.

### Native manual Prop jobs over MCP

The manual Prop paths of the asset-job reads return contract
`native_manual_prop_v1`, not the Electron job/item graph. Use `asset_job_list(projectId, assetId?, query?,
offset?, limit?)` to discover exact card and job IDs. Then
`asset_job_get(projectId, assetId, id)` returns saved review metadata and
possible UI actions; it does not read media or GLB bytes.
`asset_job_validate(projectId, assetId, id)` additionally verifies the
original, preview, and all populated Review slots by SHA-256. It separates
integrity from readiness (e.g. a valid Candidate still needs review), and
suppresses suggested actions when files do not match. These calls do not
accept file paths, change review, or run the manual workflow for the user.

### Asset Studio job drafts and local creation

The first native slice of the old Composite and Prop Set job workflow is
separate from manual Prop jobs, batches, Asset Sets and finished asset cards.
`asset_job_create(projectId, name, mode, target, imageGenerationMode?)` saves
a Source-stage job and its workflow identity in one project. Specify
`mode: "composite"` or `mode: "prop-set"` on `asset_job_list` to discover
drafts; omit the mode to keep the manual Prop job list. Use the exact draft
ID and project ID with `asset_job_get` (omit `assetId`). Drafts survive
restart and project backup/restore. Open a saved draft in **Assets → Asset
Studio** to attach or replace one local PNG, JPEG or WebP reference. The
original and thumbnail are verified job-owned copies, included in backups;
the picked file is never edited. Selection or attachment does not advance
the job. **New Job** on this screen requires a name, target and local
reference for either type. Its image mode is only persisted as a
preference. A canceled or invalid reference creates no draft, and a
successful save opens the exact new job in Source. MCP may still create a
draft without a source. In Gallery, **Composite** or **Prop Set** opens
New Job with the selected frame, the concept name and its description.
The new job keeps its own verified original and preview and records the
exact concept and revision. Detaching a frame from Gallery does not affect
existing jobs. A stale selection or mismatched cached thumbnail is refused.
Drag over the saved reference to set the Source crop in original
image pixels. Escape or release outside the canvas cancels the gesture;
**Clear selection** removes the saved rectangle. The crop is saved with the
exact verified source and does not change any image bytes. Replacing the
reference with a different image clears the crop. **Edit brief** in Source
opens the target, Include, Exclude and optional free-text Dimensions.
Include and Exclude use one entry per line; empty lines are skipped.
Only **Save brief** changes the stored brief, and it rejects a stale form
instead of replacing a newer edit. A save does not alter the source, crop
or other jobs; `asset_job_get` reads the saved fields. The optional
**Reference plan** preference is off by default. **Prepare reference inputs**
writes the unchanged source, exact original-pixel PNG crop (if selected)
and an analysis prompt to a job-owned folder. Enabling alone creates no
files. **Copy analysis prompt** verifies the saved package before copying
the prompt and local file paths without sending them. A different source,
crop or saved brief requires fresh inputs. **Import plan.md** checks the
returned UTF-8 plan against the original required sections and current
input checksums. **View accepted plan** reads the saved version, not the
writable return file. Replacing or removing that file cannot change an
accepted plan. Versions are included in project backups; if the brief
changes, the previous plan is still readable but no longer current.
**Continue** advances to Composition only after checking the managed source,
its crop, and the accepted plan and package if reference planning is on.
If planning is off, any saved plan remains in history, not an active input.
The saved stage survives restart or backup restore. **Back to Source**
does not overwrite the brief or its history. **Prepare composition request**
previews a local text request from the checked original, crop coordinates,
literal brief, and the optional verified accepted plan. **Copy request**
rechecks those saved inputs and copies exactly what was previewed, or refuses
if the inputs changed. Nothing is sent to Codex or a provider. The catalog MCP
submission stores a separate pending proposal without accepting items or
placements, creating output slots, starting generation or advancing the
stage. Use the exact numeric workflow revision from job readback (and job
revision if supplied). These are project-scoped snapshot tokens, not counters
to increment yourself. Wall and window modules resolve to front and side;
missing placements are not manufactured. In **Composition**, review the
masters, sizes, views, placements and assumptions, then **Accept composition**
or **Request changes**. Acceptance rechecks the exact displayed proposal and
its source inputs. Rejecting clears the pending proposal without overwriting
the working catalog. Existing masters omitted from a revision are retained;
omitting placements retains active placements, while an explicit empty list
stays empty. An accepted empty composite is not ready to assemble. Review
does not advance to Images, generate assets, or expose an MCP approval tool.
**Continue to Images** is separate from review. It checks the current,
accepted, nonempty catalog again, and requires at least one approved placement
for Composite but not Prop Set. The stage opens a read-only list of accepted
masters and views; it neither makes candidates nor runs a provider. Navigation
survives restart and restore. **Back to Composition** works even if a saved
input later becomes unreadable.
Images lists required color roles separately for each master: normal catalog
views for modules and shared props, and four separate foliage views.
**Enable depth maps** / **Disable depth maps** saves a job-wide preference
for solid masters. Modules use their approved views; shared props need only
front depth; foliage never needs depth. These are requirements, not
candidate records. Changing depth does not create files, change placements,
invalidate catalog acceptance or launch a provider.
In manual image mode, each color-role button previews a local preparation request for precisely that
accepted master and view. It uses the checked original, crop coordinates,
brief, catalog and optional enabled accepted plan. **Copy preparation request**
revalidates the inputs and copies exactly the displayed request; stale or
damaged inputs leave the clipboard alone. This is not a saved external-generator
prompt. It generates no images and sends nothing.
**Edit image prompt** opens a separate plain-text editor for that card. Save
explicitly before **Copy image prompt**. Saved text and prior edits survive
reopen; changing depth alone does not affect a color prompt. A changed card
or damaged reference blocks the clipboard. Editing prompt text does not
change approvals, generate images, or create candidates.

**Save one manual Color Front prompt over Project MCP.** Read
`asset_job_get({projectId,id,promptTarget:{itemId,role:"image:front"}})`
for the exact module or shared-prop master in active Manual Images, without
`assetId`. The optional `workflow.manualImagePrompt` reports only `itemId`,
`role`, `lineageHash` and `status` (`empty`, `current` or `stale`). It does
not return paths, preparation text or stored prompts. Invalid or unverified
inputs fail without selecting another row.

Call `asset_job_manual_image_prompts_save` with `projectId`, `id`, the exact
`expectedJobRevision` and `expectedWorkflowRevision` from that read, and
one `outputs: [{itemId, role:"image:front", lineageHash, prompt}]` entry.
It checks the accepted catalog, original source, crop and enabled plan again
before storing plain text. A `saved` result returns new `jobRevision` and
`workflowRevision` tokens. With both revisions current, `already-saved`
keeps the existing text and both tokens, even if the supplied text differs.
An earlier prompt is retained in history when saving for a new lineage.
Stale revisions fail even on a repeat. The UI's explicit **Save** and **Copy
image prompt** still work. Omitting `mode` keeps this single-slot contract.

**Prepare image prompts** opens a checked summary for the current Manual
Images job: up to eight required roles per page in accepted master order,
color before depth for each master. It distinguishes missing or earlier
prompt text from already-saved text and waiting inputs. It does not choose
targets by whether an image has already been imported. **Copy prompt-writing
request** checks the same page and its actual references again and copies
only eligible rows from that page, up to 480 KiB of request text. A page
with nothing eligible or a failed check does not change the clipboard.
Color uses the checked original and crop. Depth uses the exact verified
accepted color of the same view, never a Pending replacement. Get the
bundled style sample via that Depth card’s **Open reference folder**.
The packet is local context for writing prompts, not generator text or a
terminal dispatch. Nothing is sent, generated or saved by Copy.

**Save a prompt batch over the same Project MCP tools.** Read one role
with `asset_job_get({projectId,id,promptTarget:{mode:"batch",itemId,role}})`
without `assetId`, or use the checked local packet. The read returns
`workflow.manualImagePrompt` with `itemId`, `role`, `lineageHash` and
`status` (`empty`, `stale`, `current` or `waiting`). A waiting role has a
`null` lineage and a reason; the read never includes prompt text or paths.
The supported targets are the catalog-required `image:front`/`image:side`
or the four `foliage:*` color views, plus enabled and ready solid depth
(`depth:front`/`depth:side` for Modules where required, only `depth:front`
for Shared Props). No foliage depth or sheet role is included.

Call `asset_job_manual_image_prompts_save` with `mode:"batch"`, `projectId`,
`id`, `expectedJobRevision`, `expectedWorkflowRevision`, and 1–8 closed
`outputs: [{itemId,role,lineageHash,prompt}]` entries. Send only completed
plain text for exact roles in the same project. Results are in request
order: `saved`, `already-saved`, `duplicate`, `stale-or-owner-mismatch`
or `invalid`. Only the first occurrence of a canonical item and role is
considered, even if it is refused. The writer checks both revisions and
references and keeps existing current text and earlier versions. Valid new
text commits in one write. A stale revision or changed checked inputs abort
the write. The reply does not echo the text; it returns both revision tokens
and `saved` and `remaining` counts for this call.
Prepare or refresh the next page explicitly after saving; do not reuse an
old packet with new revision tokens. This never launches Codex or a provider,
imports images, decides review or advances the stage.

Four independent Linux checks covered the headless GPUI flow at 1040×650
and the stock local Project MCP stream. Manual Copy reached only the
test clipboard and omitted waiting and already-saved roles. The stream
saved three of eight mixed outputs in one write and kept hand-written
current text. A late crop change, a different accepted color for Depth,
or closing the page blocked stale Copy; an unsaved editor kept its text.
The same project’s saved prompts were current after a cold restart. A
portable restore kept the exact text, history and media under a new project
ID, but an old packet could not be reused, even with its project ID edited.
Fresh Copy and explicit save rebound only the selected restored Front and
retained its prior text in history. This did not test a physical clipboard,
Windows, Unity or a live Codex session or image provider.

Returning to **Assets** without an active prompt editor reloads the same
selected Manual Images job if it is still at that stage, not an old preview
or a different row. Unsaved color prompt edits block switching tabs/jobs,
**Back to Assets** and **New Job**. **Discard changes** closes the local draft
and reloads the saved job without writing. A stale save leaves the typed text
in the editor. These UI behaviors were checked in isolated headless GPUI
with Motion on and off; this is not Windows or a live provider run.

**Choose image** or drop exactly one local PNG, JPEG or WebP in the
opened view’s candidate area to save it to that color role as pending. The app preserves original bytes and displays the
latest pending candidate; byte-identical replay under another name is a
no-op within the same card context. File decoding does not verify the view
or imply approval. A saved prompt is not required. **Accept image** and
**Request changes** apply only to the shown pending image after rechecking
its bytes and input context. Active acceptance is separate
from pending candidates; rejection and new imports preserve it. Accepting a
replacement preserves earlier decisions and their files. No decision advances
the stage. Dropping outside the candidate area does not import it.
The history browser is not in this slice.

Manual **Depth front request** and **Depth side request** use only the verified
accepted color of that same master and view plus the bundled depth style
reference. A newer pending color never replaces the accepted input. Copy
rechecks the saved draft, exact accepted bytes, and reference context; missing,
stale, or damaged color blocks preparation. This is local context for writing
one prompt, not generation, import, approval, or a stage transition.
**Edit depth prompt** saves separate plain text for the external generator,
not the preparation request. Only the exact saved, current text can be
copied. Replacing the accepted color with a different version invalidates the
saved prompt, while importing a pending candidate does not. Prior edits stay
in history. **Open reference folder** and **Copy both reference paths** verify
and expose exactly two local files: the accepted color for this view (original
bytes) and the bundled depth-style example. Reopening the same pair does not
duplicate files. This local delivery is not part of project backups and never
uploads either file. **Import depth PNG**, or dropping exactly one PNG onto
that open card’s import row, accepts one technically valid local PNG for the
opened depth role and exact accepted color version. It keeps the
original bytes in project backups, does not require a saved generator prompt or
an exported reference folder, and leaves the result pending human review.
Repeated imports for that exact pair do not duplicate records. The technical
check does not verify visual depth, angle or silhouette. **Review depth map** shows
the exact accepted color and the latest pending depth map side by side. Only
an explicit **Accept depth map** changes the active result. **Return for
changes** retains the current accepted map. Replaced and declined files remain
in history. Accepting a replacement color retires just the corresponding
earlier depth pair, and never deletes its files.

In the active Manual Images job, **Review color images one by one** and
**Review depth images one by one** open separate Pending queues. Required
rows follow the accepted master order, then view and candidate ID. Each row
identifies its exact master, role and candidate. **Previous** and **Next**
preview one row at a time. **Refresh queue** and each decision clear the old
preview; choose **Preview this candidate** to inspect the row again. Color
can show the checked current accepted color. Depth requires the exact paired
accepted color and can also show the checked current accepted depth.

**Accept candidate** requires a checked preview and exactly one Pending
candidate for the current inputs of this view. A damaged candidate cannot
be previewed or decided, but a damaged current rival still blocks acceptance
of an intact candidate. Earlier-input and no-longer-required rows only show
a reason; they cannot be decided here or count as a current rival.
**Reject candidate** acts only on the checked row and leaves the prior
accepted version and other pending candidates in place. If that leaves an
intact singleton, explicitly preview it before deciding. Each decision
checks the exact job, candidate, file and input binding again; no fallback
to the latest file. Accepting a replacement color retires just its paired
depth and keeps its history; importing or rejecting it leaves depth current.

**Back to Images** or leaving the selected job discards the queue view.
The shared sheet keeps its own review. The queues do not import or generate
images, approve a batch, add an MCP operation, or advance the stage.

Five independent headless Linux GPUI checks rendered actual PNG, JPEG,
WebP and grayscale depth images at 1040×650. Both queues rejected an exact
rival and accepted the remaining candidate only after a fresh preview.
A new Front color made only its paired depth inactive. Side, the separate
sheet review and saved files stayed unchanged. Earlier missing files did
not block a current singleton, but a damaged current rival did. Tampering
with a selected image, its paired color or crop refused the action without
a write. A byte-identical result under a new ID and a late preview after
leaving the queue could not reuse a decision. A cold process and a portable
restore under a new project ID preserved exact decisions and images, not
the transient queue. Blender and live providers were not called; Windows
and Unity were not tested.

**Check image readiness**
shows a read-only snapshot of required views by master. Only verified, current,
human-accepted originals count as ready; pending review is reported separately.
Depth off never creates missing roles, and enabled depth waits for its exact
accepted color. **Shared prop sheet inputs** is a separate readiness list in
accepted catalog order. It selects only one Front per shared prop: depth Front
with its verified current color pair when depth is enabled, color Front
otherwise. Side, module and foliage never fill the list. The check neither
creates nor approves a sheet and does not report Geometry readiness.
**Prepare shared prop sheet** explicitly writes a pending local 2048×2048 PNG
and SHA-verified tile mapping with exact source versions and source/output
rectangles. The mixed canvas uses black outside the tiles; color tiles retain
their neutral matte. The original coloring files are not changed. The same
current pending sheet is reused, and an earlier source version's output is
retained but not presented as current. **Review shared prop sheet** rechecks both
files and paired sources and shows the pending and current accepted overviews.
Only explicit **Accept sheet** changes the accepted version; **Return sheet for
changes** retains the accepted version and allows preparing a fresh candidate
from the same inputs. Rejected and replaced sheets are kept; none of these
actions opens Geometry.

**Read the accepted shared-prop sheet over project MCP.**
`asset_job_shared_sheets(projectId, id, expectedRevision)` uses
`workflow.revision` from `asset_job_get` and requires a current accepted
catalog. No photo export is required. A pending proposal or replacement
does not displace a still-current accepted sheet. The read verifies the
sheet PNG, its exact mapping, and the accepted Front inputs.

The array contains at most one native sheet: `artifactId` is its saved
sheet UUID, `hash` is the PNG's SHA-256, and `sheetInputFingerprint` binds
the ordered Front inputs to this job and workflow. Each member identifies
its item, role, color or depth, source hash and input fingerprint.
`sourceArtifactId` is the native accepted candidate UUID; depth also
returns `pairedColorHash`. A missing, stale or damaged sheet yields `[]`.
A wrong project/job, stale revision or missing current catalog is an error.
The map file, tile coordinates, paths and image bytes are not returned.
The read does not write files, import a shared model, or submit it for review.

**Register a whole-sheet model over project MCP.** In Geometry, call
`asset_job_shared_import` with `projectId`, job `id`, `expectedRevision`
from `asset_job_get`'s `workflow.revision`, and `sheetArtifactId` set to the
`artifactId` in `asset_job_shared_sheets`. Pass one self-contained GLB (up
to 384 MiB) as `paths: ["production-model-inbox/shared.glb"]`, with its
SHA-256 as `expectedSha256`. No photo export or member item ID is needed.

The call rechecks the accepted sheet and copies the exact GLB into managed
project storage. `source.id` identifies the registered copy; its `parentId`
is the job, not a sheet member. The same job, exact sheet and GLB hash
return that verified source with `created: false`. The workflow revision
stays unchanged. Project backups verify and include the managed copy.
This is registration only: no Pending candidate, approval, stage change,
split or geometry-to-tile match is established. Batch and other legacy
import formats remain separate.

**Submit a whole-sheet model over project MCP.** In Geometry, call
`asset_job_shared_submit` with `projectId`, job `id`, a current
`expectedRevision` from `workflow.revision`, `sheetArtifactId` from
`asset_job_shared_sheets`, and `artifactId` from the registered
`asset_job_shared_import` response's `source.id`. No item ID, path,
or approval flag is accepted. Local Blender 5.3 verifies the exact
managed GLB in an isolated temporary directory with script auto-execution
disabled. The native app rechecks
the source, accepted sheet, exact map and member lineage before writing
one whole-job Pending record, without copying the model into a second
artifact or changing the accepted catalog or sheet.

A fresh identical call reuses an existing Pending or Accepted `source.id`
with `duplicate: true` and no Blender run or write. `reviewApproved: false`
means the call did not approve anything; use `source.status` for saved
state. A rejected version is never reused: a fresh explicit submission
runs verification again and creates a new Pending ID without erasing it.
A new submission changes the draft revision tokens without changing the
catalog fingerprint. `asset_job_get.workflow.sharedSources` returns saved
Pending, Accepted and Rejected history with submission and registration
IDs, source SHA-256, sheet ID/hash/fingerprint, member count, report hash,
mesh/face counts and geometry fingerprint. It does not return reviewer
receipts, files, live verification, or a geometry-to-tile match.

The verifier bounds the Blender subprocess phase to 300 seconds including
a version probe of at most 15 seconds. The owned child is sampled every
25 ms against a 1,536 MiB working-set threshold; on Linux `wait4` also
checks the peak at exit, including short runs. This is not a hard allocation
cap. Combined stdout/stderr is limited to 12 MiB per invocation, the
report to 1 MiB, and validated evidence to 8,192 meshes and 750,000 faces.
Focused Linux worker checks covered 64 real Blender 5.3.1 version probes
and two limit refusals. The standalone Windows worker was type-checked;
the Windows application was not run.

Independent Linux QA on Blender 5.3.1 submitted a synthetic GLB with
two textured meshes and 34 faces. It added only the Pending index entry:
the managed GLB, accepted catalog, 13 exported photos, and an unrelated
module return stayed unchanged. The same request with a fresh revision
after backup restore reused its Pending ID without Blender. Wrong scope,
stale revisions, damaged inputs, and a different sheet ID with the same
image bytes were refused without edits.

**Return a whole-sheet GLB directly in Geometry.** Under **Shared prop
model**, the current verified accepted sheet's short ID and reference
count appear even before the first return. If no current grouped sheet can
be verified, finish or check its review in Images; history does not provide
another intake target. Use **Choose shared GLB** or drop exactly one
self-contained local GLB (up to 384 MiB) on that row. Unpack ZIP files
outside AetherFlow; this action does not take ZIP, FBX or OBJ. A photo
export, inbox copy or MCP call is not required.

The desktop hashes the exact bytes read from an opened regular local file
and rechecks its identity before registration. Only the basename is kept;
the selected file is not edited. The copy belongs to this job and exact
sheet (including the verified map and member inputs), not to an individual
prop or module. Registration uses the same managed store and backup rules
as MCP. The same bounded local Blender 5.3 check runs on that managed copy
before a new Pending row appears. Repeating the same file bytes for that
current sheet reuses its Pending or Accepted row without another Blender
run or save; after Reject, an explicit return can create a new Pending row.
A changed job, revision or sheet blocks the old request; an identical
sheet image with a different ID does not preserve the old binding.

Closing the chooser without a file does not start a return.
**Cancel shared return** requests a stop before the next save boundary;
it does not kill a running Blender process, and a save already starting
can finish. If the original was registered but verification or queueing
did not finish, the app keeps it and reports **Original GLB registered,
but no shared model was queued**. A new Pending row does not open its
preview, approve the source, run inventory or split the model. This is a
desktop path to the existing checks, not a new MCP tool or a guarantee
that objects correspond to individual sheet tiles.

Six independent headless GPUI checks on Linux exercised the real
Blender 5.3.1 worker on GLBs with two meshes and 34 faces. Chooser and
drop reached Pending without opening a preview. Different same-name
files and exact sheets stayed distinct across jobs; replaying a Pending
or Accepted version did not write or run Blender. Human Reject and
explicit retry kept one original and separate decisions. A backup
restored the accepted version read-only under a new project ID.

Five invalid or unsafe inputs and an in-place edit during the read of a
142.6 MB GLB were refused before registration, with file errors rather
than a cancel notice. Missing Blender kept the verified original only.
A stale chooser did not follow a new same-pixel sheet; changing that
identity after genuine verification kept the old managed original
without queueing the model. A damaged current sheet did not fall back
to an identical older image. Cancel before the local worker saved
nothing; before Pending publication it kept the registered original
only; after the save it reported the preserved Pending row. The race
checks used test-only scheduling around the actual worker and native
events. No OS file dialog, desktop drag source, Windows or live Tripo
was tested.

**Review a whole-sheet model in Geometry.** Reopen the same job after
submitting from outside the UI; a successful local return updates that
open job directly. Under **Shared prop model**, Pending
entries have **Review shared model**; Accepted entries have read-only
**View shared model**. Submission IDs distinguish same-name files. The
existing 3D viewport checks the managed GLB against the current sheet and
its map. **Accept shared model** is enabled only after enough of that exact
model has rendered visibly. Closing or switching the model clears that
evidence. **Reject** does not require a rendered frame; both decisions
recheck the exact revision, current sheet lineage and GLB SHA-256.

Only human decisions in the UI change the selected Pending row, with a
local receipt; there is no MCP approval or rejection. Rejected rows stay
in saved history but not among active review rows. Accepting a shared
source approves it for later separation only: it neither splits it nor
changes the catalog, photos, module or per-prop slots, other shared
sources, or the current stage. Inventory and separation are separate
operations; accepting the source does not run either.

An independent Linux headless GPUI run used two Blender-verified GLBs
with the same filename. A clipped or blank view did not enable approval;
the visible model did, and switching models cleared that evidence. Both
Motion settings were exercised. The operator accepted one source and
rejected the other; resubmission created a new Pending ID for the rejected
source. A changed GLB and stale sheet were refused without writes. The
13-photo export and the Stone Wall module stayed unchanged, and all three
source states survived backup and restore.

**Prepare a mapping request for one accepted shared model.** In
**Geometry → Shared prop model**, use **Prepare component mapping** on
the exact human-accepted version. Pending rows do not have this action.
If the selected source already has an indexed split, the row directs
you to **Separated prop models** instead of preparing another split.
That message reports a saved operation, not that all outputs have passed
review or reverified.

The preview gives the short shared submission ID, the accepted sheet ID
and the number of references. **Copy mapping request** repeats the
checks before placing the same text on the clipboard. Prepare and Copy
verify the exact workflow revision, accepted decision, original GLB
digest, current sheet PNG, map and source references. The final clipboard
dispatch rechecks the visible job and source row, the request token and
the verified files' identities without rehashing large files on the UI
thread. A changed or damaged input, a newly indexed split, or closing
the request or leaving its scope prevents the old copy.

The local text is capped at 36 KiB. Its versioned JSON contains
`projectId`, job `id`, `expectedRevision`, `sharedSourceId` (reviewed
submission), `registeredArtifactId`, `sourceSha256`, `sheetArtifactId`,
`sheetSha256`, `sheetMapSha256`, `sheetInputFingerprint` and up to 64
ordered `members` with the same role, source IDs and hashes as
`asset_job_shared_sheets`. It omits names, local paths and image bytes.
The text explains how to inventory, page faces, optionally inspect and
submit explicit assignments using existing Project MCP tools. The reader
must use actual sheet/map and geometry evidence, and stop rather than
guess if any match is unclear. A current Photo handoff can supply the
visual files; metadata alone cannot. Copy does not save an operation,
run Blender, launch Codex, assign faces or submit anything.

Five independent headless GPUI checks on Linux exercised Prepare and
Copy at 1040×650. A same-name Pending model had no action; same-title
projects and a backup restored under a new project ID copied only their
own exact IDs. Neither Prepare nor Copy changed project files. The
standard empty photo-status lock created on first Geometry open was
checked separately. Six damaged inputs and three edits after the
background check left the clipboard and saved state untouched, as did
a late result after Close, navigation or a same-pixel sheet replacement.

A separate deterministic local stdio driver used the copied IDs and
actual sheet/map to inventory 34 faces with Blender 5.3.1, render two
512×512 Workbench guides, and submit explicit assignments for Pending
props with 20 and 14 faces. The third prop stayed Waiting. In another
job, two visually identical reference crops were intentionally
ambiguous; the driver stopped without calling partition. Neither case
used an agent to infer the mapping. Clipboard delivery was observed
at the GPUI toolkit boundary, not the desktop clipboard. Windows and
live provider use were not tested.

**Inventory an accepted shared model over project MCP.** In Geometry,
call `asset_job_surface_run` with `projectId`, job `id`, the current
`expectedRevision` from `workflow.revision`, `mode: "inventory"`, and
`sharedSourceId` from the Accepted entry in `workflow.sharedSources`.
It takes the reviewed submission ID, not the registered artifact ID,
an item ID or a file path. The local Blender 5.3 worker inventories
the exact GLB; the app rechecks its SHA-256, human decision, current
accepted sheet, map and member lineage before publishing.

Each successful call registers a separate `operationId` and immutable
JSON receipt at `asset-studio-shared-inventories/<job>/<operation>.json`.
The project index links the receipt outside the revisioned draft. The
response includes `sharedSourceId`, the unchanged `workflowRevision`,
`componentCount`, `meshCount`, `faceCount`, the original Blender report
digest `reportSha256` and the saved receipt digest `receiptSha256`, with
`checkpointId: null` and `outputs: []`. Inventories are limited to
8,192 components, 750,000 total faces and a 16 MiB receipt. It changes
no review decision, draft, catalog, module, model bytes or stage. The
backup and restore allowlist recognizes only a valid job and canonical
operation UUID here. The backup includes only indexed receipts whose
bytes and lineage reverify, not unregistered neighbors.

Read `asset_job_components_list` with `projectId`, job `id`, current
`expectedRevision` and that exact `operationId`. The app rechecks the
same current accepted source and receipt without launching Blender or
writing. The response is `{operationId,total,offset,components}`: pass
`offset` and `limit` for up to 100 rows (defaults 0/50). Rows contain
`componentId`, Blender object name, face count, bounds and material slot
labels, not material mappings. Only a named `componentId` enables
`faceOffset` and `faceLimit` for up to 1,000 local face indices
(defaults 0/100). Serialized component rows are capped at 512 KiB.

Components are connected islands after Blender import, not props or
object counts: seams and hard edges can leave several islands in one
named mesh. The inventory checks face coverage but does not render a
preview, assign any prop, split geometry, verify a UV/material mapping,
or create per-prop review candidates. No new GUI controls are added.

Independent Linux QA on Blender 5.3.1 matched two direct legacy inventory
reports: each fixture had two named meshes and 34 faces, but the fixture
with split edges had 17 connected components and the seam-free fixture
had two. Named face pages covered each object's local faces exactly once.
The accepted sheet, catalog, review rows, module and existing Geometry
controls stayed unchanged. An existing receipt from before the backup
allowlist fix restored byte-for-byte; the same page read with Blender
absent did not touch project files. Windows and live Tripo were not tested.

**Inspect exact components over project MCP.** In Geometry, use
`asset_job_surface_run` with `mode: "inspect"`, `projectId`, job `id`,
current `expectedRevision` from `workflow.revision`, the accepted
`sharedSourceId`, the exact saved `inventoryOperationId`, and 1–8
distinct `componentIds` from that inventory. The app rechecks the
human-accepted source, GLB SHA-256, current sheet and map, and the
inventory receipt. Local Blender 5.3 must reproduce the same component
evidence; it renders each requested component from the fixed legacy
orthographic view using Workbench. These are geometry views, not
textured or PBR verification.

Each PNG must decode to 512×512 RGBA8 and be no larger than 2 MiB. It must have
at least 32 visible pixels (alpha ≥32), at least one pixel with alpha
≥224, and four transparent corners. A blank, missing, extra or
unverified image rejects the entire batch. There is no guessed fallback
angle. The bounded worker permits a 16 MiB Blender report; the native
inspection receipt is limited to 128 KiB.

A successful call records a new `operationId` and returns the unchanged
`workflowRevision`, `sharedSourceId`, `inventoryOperationId`,
`inventoryReceiptSha256`, Blender `reportSha256` and native
`receiptSha256`. The ordered `outputs` contain only each
`componentId`, `format: "png"`, project-relative `path`, `sha256`,
`bytes`, `width`, `height` and `foregroundPixels`. PNG hashes identify
the files for this run, not a guaranteed byte-identical rerender.

The project index links one complete managed batch outside the draft:
`asset-studio-shared-inspections/<job>/<operation>/receipt.json` plus
the verified `inspect-<componentId>.png` files. A failed run never
registers a partial batch. Backup and restore allow only the canonical
job/operation path and those exact filenames; the indexed receipt and
all PNGs are rechecked. The operation does not assign faces, split or
export any model, edit a review, advance Geometry or add a GUI control.

In the scoped Linux Blender 5.3.1 test, three geometry views matched
independently rendered Electron reference images pixel for pixel after
decoding. The two-component control showed 137,639 and 62,490 foreground
pixels; the other source's valid view showed 91,590. A repeat got a new
operation ID. A real mixed batch with a fully transparent second view
was refused even though Blender exited successfully, and no partial
state was published. Unsafe storage was refused without revealing an
absolute path or changing the source or outside target. Backup and restore
preserved the exact checked PNGs and receipt. Geometry, workflow revision
and existing Motion behavior stayed unchanged. No Windows or live provider
was exercised.

**Partition an accepted shared model over project MCP.** In Geometry,
call `asset_job_surface_run` with `mode: "partition"`, `projectId`, job
`id`, current `expectedRevision` from `workflow.revision`, the accepted
`sharedSourceId`, its exact `inventoryOperationId`, and explicit
`assignments: [{componentId,itemId,faceIndices}]`. Every source face
must be assigned exactly once using its exact component ID and local
face index. Targets must be current members of that shared-prop sheet.
A nonempty subset is valid: an item with no assigned faces gets no new
candidate. The app does not infer a mapping from names, materials, tile
order or placement, and does not fill a missing prop.

The request is limited to 10,000 assignment rows, 100,000 face indices
per row and 200,000 source or assigned faces. The 4 MiB MCP envelope
applies only to a parsed partition tool request with an assignments
array; other requests still have the 512 KiB limit. Model outputs are
bounded to 1 GiB per batch and the saved receipt to 8 MiB.

Local Blender 5.3 operates on the verified shared GLB and must reproduce
the exact saved component inventory. Its pre-export checks verify face
conservation, world geometry, UVs, corner normals and material
assignments through the split and join. Rust also reads the self-contained
static GLBs and checks assigned triangle counts and world bounds; it
checks FBX structure, the BLEND header and the exact file SHA-256 hashes.
This is not an independent Blender reopen of FBX/BLEND or a PBR audit of
all the exported formats. A failed check registers neither partial outputs
nor candidates.

A successful call links one complete package under
`asset-studio-shared-partitions/<job>/<operation>/`: `receipt.json`,
one `part-N.fbx` and `part-N.glb` per assigned item, and
the packed `partition.blend`. The normalized receipt pins the source,
accepted sheet and map, inventory digest, explicit assignments and
format evidence without exposing worker paths. The response includes
`operationId`, the new `workflowRevision`, `sharedSourceId`,
`inventoryOperationId`, `inventoryReceiptSha256`, `reportSha256`,
`receiptSha256`, `componentCount`, `conservation`, `candidateIds` and
`outputs`. Each output has `format`, project-relative `path`, `sha256`
and `bytes`; FBX and GLB also have `itemId` and `candidateId`. Backup
and restore check the indexed canonical package, receipt and file hashes.

The commit creates one distinct Pending `geometry` record per assigned
prop in `asset_job_get.workflow.sharedGeometryReturns`, with a
candidate ID, operation, item, source and sheet IDs, face count and both
model hashes. It changes the job and workflow revision tokens, not the
catalog, source, photos, other candidates or current stage. A completed
shared source cannot be partitioned again under the same source ID.
This MCP operation only creates Pending candidates; it never reviews them,
prepares a texture handoff or accepts a material return.

Independent Linux QA on Blender 5.3.1 passed two synthetic cases: a
34-face model split explicitly 20/14 and a 38-face connected-component
case split 31/7. Each run created two Pending props and left an omitted
third member alone. The reviewer independently reopened all ten FBX, GLB
and BLEND outputs on those fixtures and confirmed the packed texture
pixels and zero measured UV delta. That is test evidence, not an extra
production verification step. A cut that failed the corner-normal proof
wrote nothing. Changing to a different accepted sheet with the same image
while Blender finished still blocked publication and kept the newer sheet
untouched. Backup restored the checked package and Pending records; the
existing Geometry controls and Motion rendering were unchanged. No
Windows or live Tripo was exercised.

**Review a separated prop by hand.** After a split, open **Geometry →
Separated prop models**. Each pending version has its own **Review
candidate** button, short candidate ID and face count; an active accepted
version has **View accepted model**, opens as **Accepted prop model** and
has no decision buttons. A current sheet member with neither shows
**Waiting for assignment**. Multiple
still-current Pending versions can be reviewed separately. Superseded
acceptances, rejected candidates and stale versions stay in history.

**Accept candidate** is enabled only after the exact prop's model has
rendered visibly in the viewport. A thin clipped strip or a blank frame
does not count; closing it or choosing another version resets that proof.
**Reject**
does not require a rendered frame. Both decisions still recheck the
current job and workflow revision, item, approved whole source and sheet,
sealed inventory, partition and saved files; stale or damaged inputs are
refused, including for Reject. Viewing an accepted prop also rechecks its
exact partition GLB, not a fallback based on the name or the latest split.
Review uses the existing viewport and does not run Blender.

Accept changes the active version for this item only and keeps any
previous acceptance in history. Reject records a decision without replacing
the prior active result. `asset_job_get.workflow.sharedGeometryReturns`
reports `pending`, `accepted` and `rejected`; only the stored active
acceptance has `active: true`, and human decisions carry
`review: {reviewedBy: "human", reviewedAtUnixMs}`. This read is saved
metadata, not verification that an old acceptance is still current or that
its files are intact. No MCP tool can record this decision. The checked
project backup keeps the decisions with their exact partition packages.
Review does not change the stage, other props, the whole-source review,
or individual modules. Preparing a texture handoff or staging a material
return is a separate explicit operation.

Independent headless GPUI checks on Linux used partitions actually
produced by Blender 5.3.1. In the 20/14-face case the reviewer accepted
the 20-face prop and rejected the 14-face prop; in the 31/7-face case the
reviewer accepted the 7-face prop and rejected the 31-face prop. A
23-pixel clipped strip and a frame with no model pixels could not enable
Accept. Damaged GLB, FBX or receipt and a different accepted sheet with
identical image bytes blocked review. Rejecting a separately partitioned
replacement kept the prior 20-face acceptance active and the neighboring
Pending prop unchanged. A checked backup reopened the exact accepted
model read-only without Blender. The omitted prop still showed Waiting,
and the existing Motion behavior held. This was not a Windows, Unity,
Tripo or texture-return test.

**Prepare a local shared-prop texture handoff over project MCP.** Call
`asset_job_handoff_prepare(projectId, id, expectedRevision, kind)` with
`kind: "texture"` and the current `workflow.revision` from `asset_job_get`.
The exact native job must be in Geometry with a current accepted catalog
and no pending catalog proposal. Only shared props are considered;
individual modules and foliage are excluded even from `waiting`.

Each eligible item requires its exact active, human-accepted separated
geometry tied to the current approved whole source, sheet, inventory and
partition. The saved partition proof already establishes one joined mesh:
the export copies that FBX unchanged and pairs it with the item's checked
original accepted color Front. A configured, current accepted Side is
included when available. Another view, depth map, sheet tile or thumbnail
cannot substitute for Front. A missing qualifying geometry or Front
leaves that item in `waiting`. Damaged claimed inputs, including a
claimed current Side, fail the operation rather than silently disappearing.

A nonempty package is `ready` when every shared prop qualifies and
`partial` otherwise. With none eligible, the call fails without creating a
handoff. Every successful explicit call creates a new `operationId` even
on the same revision and never replaces a prior package. Besides the
project/job IDs, `kind`, `scope: "separated-shared-props-v1"`, revision,
status and the `receiptSha256`, the response returns the project-relative
`directory`, its `entries` (`itemId`, `itemName`, `candidateId`, `role`,
package-relative `path`, `bytes`, `sha256`), and `waiting` items with a
reason. It does not return absolute paths.

Checked files are staged and revalidated against current lineage before
publication. The package under `asset-studio-shared-texture-handoffs/<job>/<operation>/`
contains `handoff.json` and one `<item>/` directory per eligible prop with
`model.fbx`, `color-front` and the optional `color-side` original.
Image suffixes are `.png`, `.jpg` or `.webp`. The bounds are 64 shared
items, 4 GiB of payload, 1 MiB per receipt and 1,000 saved handoff records
per project. Keep these managed folders intact: the verifier and backup
expect the exact announced files, not returned texture models mixed in
with the inputs.

Backup and restore include only indexed canonical packages whose receipts,
historical input identities and file hashes verify. Keeping the historical
bytes is not proof that those inputs are still current. The same internal
current check compares the exported item/role bindings, not the saved
revision number or the old waiting snapshot. Project MCP has no public
handoff read or folder-open action. Preparation does not launch Blender
or Tripo, send files, advance the job or approve/receive textures.

Linux checks on the C and D partitions made by Blender 5.3.1 confirmed
byte-exact FBX and original Front PNG copies, with the selected item's
Side JPEG only where applicable. The actual handoff ran without Blender.
Repeat produced new packages, and no package was created with no eligible
prop. A newly accepted geometry or changed accepted Side made the old
handoff noncurrent without changing its bytes; an unrelated rejection
did not. Backup restored the current and earlier canonical packages under
a new project ID. Late source tampering during a 45 MiB copy blocked
publication. Independent headless GPUI renders of Geometry were pixel
identical before and after. Windows, live Tripo and material return were
not exercised.

**Take a shared prop through manual texturing from Geometry.** Under
**Texture handoff**, **Prepare texture package** writes a new checked local
package using the same FBX and original color inputs as the MCP command
above. The package shows Ready or Partial, the counts and any waiting
props. Reopening Geometry checks the selected job's latest saved package;
it does not prepare another one. Click **Open texture folder** separately
to ask the system to open that checked folder. The app checks the exact
latest package, receipt, files and exported source lineage first. A stale,
missing, changed, or unsafe package is not opened, and the app does not
fall back to an older package. Preparation alone does not open a folder.

Upload and download in Tripo Studio yourself. In **Shared prop textures**,
use **Choose textured GLB** or **Drop one GLB here** on the exact prop's
row, even for a prop with no material history. The row needs its current
accepted separated model and original color Front. A current Pending or
Accepted material blocks a new local return to that slot. One regular,
self-contained GLB up to 384 MiB is accepted for checking. It does not
need to be in the project inbox, and an earlier handoff is not required.

The app keeps a checked managed copy of the original without changing
the downloaded file or storing its outside path. The same local Blender
verification as the MCP route below creates one Pending material, not an
accepted material or a new workflow stage. Changed references or a stale
selection are not rebound. If verification stops after registration, the
original can remain saved without a Pending candidate; the app reports
those as separate outcomes. No preview or review decision happens
automatically. Use **Review textured return** to continue. This desktop
route does not add any MCP tool or relax its inbox/SHA-256 checks.

Eight independent headless Linux GPUI cases exercised both local paths.
Choose with Front and Side, and Drop with Front only, each used actual
Blender 5.3.1 to stage the exact prop as Pending. Only an explicit human
decision changed its review state; accepted material reopened read-only
after restore. Ready and Partial packages kept exact FBX and original
color bytes, without opening automatically. A late unexpected nested
entry, leaving Geometry and choosing a different job prevented dispatch.
Changing an outside GLB during the actual read prevented registration.
Unavailable Blender kept only the checked registered original, with no
Pending. Chooser responses and OS-open calls were intercepted; actual
system dialogs, file-manager behavior, Windows and live Tripo were not
tested.

**Stage a manually textured shared prop over project MCP.** Register one
self-contained GLB (up to 384 MiB) with `asset_job_model_import` using
`{projectId,id,expectedRevision,stage:"material",itemId,paths:["production-model-inbox/<name>.glb"],expectedSha256}`.
The job remains in Geometry: `stage: "material"` selects the return role,
not a new workflow stage. Use the current `workflow.revision`. This branch
requires the exact current human-approved separated FBX, its owning
accepted whole source, sheet and inventory/partition receipts, plus the
prop's accepted original color Front and its configured current Side if
present. It does not require an exported texture or photo handoff. Do not
supply an `operationId`; the existing module import still requires its
photo operation ID and omits `stage`.

Registration copies the exact GLB into managed storage. It returns
`status: "registered"`, `pending: false`, `created` and the `source` ID,
owner, SHA-256, byte count, lineage SHA-256 and accepted baseline
candidate ID/SHA-256. Repeating the same current binding and GLB hash
returns the same verified source with `created: false`. Registration
alone does not change the job revision or run Blender.

Submit with `asset_job_return_submit` using the current revision and
`{projectId,id,expectedRevision,stage:"material",assignments:[{artifactId,itemId}]}`,
where `artifactId` is that registered `source.id`. This checks the same
exact item and original material inputs, then runs the bounded local
Blender 5.3 `verify-preview` on copies of the original return GLB and its
accepted partition FBX. It records exact comparison flags for geometry
and UVs and saves a separate re-opened, hash-checked `preview.glb` and
normalized `receipt.json`. The preview records the supported Base Color
and UV evidence; its texture sides are capped at 1024 pixels, not the
original maps. A genuine geometry or UV difference is a warning, not a
compatibility pass or a rejection. This is not visual quality, all PBR
channels, equal geometry across representations or Tripo provenance.
Malformed files, invalid evidence and changed source authority fail the
submission without replacing the registered original. The worker bounds
are 300 seconds including version check, a sampled 1.5 GiB working set,
8,192 meshes, 750,000 faces, 512 MiB for the baseline FBX, 384 MiB for
the input and preview GLBs, and 1 MiB each for the report and receipt.

The response gives `candidateIds`, `duplicates` and the `workflowRevision`.
One successful new candidate changes the saved draft revisions and is
Pending, without replacing geometry, other props or the stage. With a
fresh revision, exact replays of a checked current Pending or active
Accepted material report its candidate in `duplicates` without running
Blender again. A different current result is not overwritten. A rejected
or superseded version does not block a new eligible submission; the
new candidate still goes through preflight.

Before submission use `asset_job_return_map` with `stage: "material"`,
`projectId`, job `id`, current `workflow.revision` as `expectedRevision`,
the exact shared-prop `itemId` and `artifactIds: [source.id]`. Do not pass a
Geometry photo `operationId`. For a batch, replace `itemId` and `artifactIds`
with one to four distinct `assignments: [{itemId, artifactId}]` at the same
workflow revision. Preflight the exact pairs in one call and stop if any row
is blocked. Submit only those pairs at the same revision, and only when
requested. The read verifies the current source and approved
geometry, reports the exact destination and any occupancy blocker, and can
return an independently checked `duplicateCandidateId` for an exact replay.
It does not create a Candidate, stage files, or call Blender. CI 50476580453
passed the actual stdio scope/refusal tests and an explicit Blender 5.3.0
fixture covering ownership, changed bytes, exact replay and occupied slots.
Both prior Geometry mapping tests passed unchanged in scope.

`asset_job_get.workflow.sharedMaterialReturns` is absent until a return is
staged. It lists saved candidate IDs with `pending`, `accepted` or
`rejected` status, item/source and baseline IDs and hashes, lineage,
receipt/preview hashes and byte counts, and the bounded
`summary` (`meshCount`, `faceCount`, `geometryCompatible`, `uvCompatible`,
`warnings`). `uvCompatible: null` means there was no UV comparison.
Warnings can be `geometry-differs`, `uv-layout-differs`,
`uv-comparison-unavailable`, `missing-uv-layers`, `missing-materials`, or
`missing-texture-files`. Human decisions also include
`review: {reviewedBy: "human", reviewedAtUnixMs}`. Only the active
acceptance for an item has `active: true`. These are saved results, not
a live check of whether the lineage is current or its bytes intact. No
paths or file bytes are exposed.

Checked backup/restore retains the indexed exact original `source.glb`
in `asset-studio-shared-material-sources/<job>/<item>/<source>/` and the
separate receipt and preview in
`asset-studio-shared-material-returns/<job>/<item>/<candidate>/`. Restoring
the bytes does not re-approve or reverify the current material. MCP only
stages candidates; human decisions are separate. There is no Tripo
upload. Assembly below uses the exact human-accepted original, not the
reduced review GLB.

Independent Linux checks with Blender 5.3.1 matched four derived GLB
previews byte for byte to the unchanged Electron worker, including the
C and D fixtures and a return without UVs or materials. Even C's original
paired GLB reported a geometry difference and matching UVs against the FBX:
the warning reflects exact importer fingerprints, not a geometry verdict.
One 1536×768 color map kept its original pixels and produced a 1024×512
preview with a different decoded-pixel hash. Equal original and proxy bytes
in another case kept separate roles. Checked backup restored the exact
files after inbox removal; an exact replay needed no Blender. A concurrent
human geometry acceptance after the worker wrote the proxy blocked
publication without a new Pending record or package. Geometry/Motion
renders stayed unchanged in headless GPUI. No Windows, live Tripo or
material approval was exercised.

**Review a textured prop by hand.** A desktop-staged Pending material is
shown on that prop's row. After staging over MCP, reopen the exact Geometry
job. Under **Shared prop textures**, **Review textured return**
opens one current Pending candidate. **View accepted material** opens the
current active accepted version read-only. The viewer shows the original
color Front's short ID and hash plus the saved compatibility warnings for
this candidate. It renders the verified derived GLB, not the original;
preview texture reduction does not alter the saved source. A warning
calls for human review and does not alone prevent acceptance.

**Accept material** requires a visibly painted model in that exact
preview. Closing it or opening another candidate resets the gate; a blank
frame or thin clipped strip is insufficient. **Reject** can be used before
that frame is visible. Opening and both decisions recheck the exact
current prop, revision and accepted geometry/color lineage along with the
original GLB, saved receipt and preview. Stale or damaged inputs are
refused. Review does not run Blender and there is no MCP decision.

Accept makes only this item's material active, keeping earlier versions
and decisions. Reject leaves its previous acceptance alone. The section
shows earlier and rejected counts; they are not actionable current
models. If no current material qualifies, the row offers direct import
for ready inputs or points back to the accepted split and original Front.
Geometry, other props and the stage do not change.

Ten independent headless Linux GPUI cases used Blender 5.3.1-generated
fixtures. The painted preview showed the saved warnings; a 23-pixel strip
and a full blank frame could not enable acceptance. New accepted Side or
sheet candidates with identical pixels still invalidated the open review.
Tampered original, proxy, receipt or sealed partition files were refused
both on open and after paint without recording a decision. Rejection kept
the earlier acceptance; only the next verified Accept moved that prop's
active material. Motion, read-only reopen and backup/restore were checked.
Equal original/proxy bytes did not merge their identities. Review and an
exact replay needed no Blender. Windows, Unity and live Tripo were not
tested.

**Continue to Geometry** checks the current catalog and nonempty Composite
placements, then verifies every required accepted color/depth file and its
exact pairing. A current pending role blocks the transition even if the
previously accepted file still counts towards readiness. For shared props the
current accepted sheet and mapping must verify, and a pending sheet for the
same inputs blocks entry. Earlier, noncurrent candidates remain in history
rather than blocking the current inputs. **Back to Images** does not alter
files or decisions and is available for repairs. The individual module
import below requires a separate, current photo export.

In **Geometry → Photo handoff → Export all photos**, the app writes a fresh
local folder of exact accepted originals and a `photos.json` manifest. The
colored folder holds the original color views, including foliage. Modules
use paired depth where enabled, otherwise their original color also serves
as geometry input without a second copy. Shared props reference one physical
accepted sheet and its verified `sheet-map.json`; original companion Front
depths are included only for members of that accepted sheet that use depth.
Partial runs report waiting item/role rows, and empty runs create no export.
Exports never advance the job or send files. The latest registered export
reappears on reopening Geometry. The project keeps a receipt outside the
export folder and verifies the manifest, exact files, and hashes before
showing it. **Open folder** rechecks that exact export; an intact outdated
export is labeled and openable, while a damaged one is not. A failed or empty
export does not replace the previous registered one. Older unregistered
folders are left on disk. These are derived local copies; checked project
backups preserve the source assets and decisions, not export folders or
their local registry.

Returning from **Settings** to **Assets** in the same project resumes the
open Geometry job by its saved ID. The app reloads the job's saved stage,
rechecks the latest registered photo export and rebuilds the module rows.
It does not export again, open a folder, change the job, or reopen a model
preview. An unfinished **New Job** form stays open; cancelling it returns
to the previously selected Geometry job.

**Export accepted photos over project MCP.** For a job saved in Geometry,
read `workflow.revision` with `asset_job_get(projectId, id)`, then call
`asset_job_photos_export(projectId, id, expectedRevision)`. It uses the same
local writer as **Export all photos** and does not require the job to be
open in the app. A stale revision or a job outside this project and stage
is refused. It never advances the job, opens a folder or sends files to
Tripo.

- `ready`: a registered package with all required photos.
- `partial`: a registered package of the available accepted photos, with
  unresolved item IDs and roles in `waiting`.
- `empty`: no files to export. `operationId` and `directory` are null,
  `fileCount` is zero, and the previous registration is unchanged.

Nonempty exports return the registered UUID in `operationId`.
`directory` is relative to the project root and each `entries[].path` is
relative to that package. Entries identify verified roles, candidate IDs
and hashes. `fileCount` counts payload files, not role entries or the
`photos.json` manifest. The response omits original local paths and raw
diagnostics. Every explicit nonempty call creates a new package even on
the same revision. The prior directory remains on disk; the historical
read below can verify it, but it cannot replace the current export. Unlike Electron, this uses native
Geometry jobs and receipts, not an Electron operation or artifact record.
If Geometry was already open, reselect the job or return to **Assets** to
refresh the photo status and module rows.

**Verify a Geometry photo export over project MCP.** In Geometry,
`asset_job_get(projectId, id)` keeps the latest pointer in `workflow.photoExport`
and lists up to 64 recorded operation IDs in `workflow.photoExportHistory`,
newest first. Discovery does not verify package bytes. Use the selected
operation ID and `workflow.revision` in
`asset_job_photos_read(projectId, id, expectedRevision, operationId)`.

The read checks that exact manifest, files and role mapping. Only the latest
matching export can be current. An older export stays `outdated` even if
its inputs match. The receipt retains the original waiting slots; top-level
waiting slots describe today's inputs. A damaged or missing package never
falls back to another operation. No paths or writes. The latest operation
from a prior single-anchor Rust project is retained on the next export;
unregistered directories are not scanned or retroactively trusted.

The history lookup passed the ordinary Linux tests and the exact stdio
checks in 50471975877, including matching old inputs, a true legacy
single-anchor migration, damage isolation and missing registration.
Run 50473411937 also verified newest-first discovery over real stdio,
including the empty-registry case (384 suite tests + 7 isolated tests).


**Register a module GLB over project MCP.** Call `asset_job_model_import`
with `projectId`, the saved Geometry job `id`, exact module `itemId`,
`expectedRevision` from `asset_job_get`'s `workflow.revision`, and the
current verified photo export's `operationId`. The module needs its
current Front and paired depth when enabled. Place one self-contained GLB
(up to 384 MiB) directly in this project's `production-model-inbox`.
Pass `paths: ["production-model-inbox/module.glb"]` and its lowercase
SHA-256 as `expectedSha256`. Absolute paths and other formats are refused.

The command copies the verified bytes into project storage and returns the
registered `source.id`, byte count, SHA-256 and input lineage. The same job,
module, photo operation, lineage and file hash return the same verified
source ID with `created: false`. The job's revision does not change. This
source is not a pending candidate: it does not change a review slot, approve
the model, or advance the stage. Registration does not replace the manual
GLB drop below.

**Check the exact module mapping over project MCP.** Call
`asset_job_return_map` with `projectId`, job `id`, `itemId`, the current
`workflow.revision` as `expectedRevision`, the registered photo
`operationId`, `stage: "geometry"`, and `artifactIds: [source.id]` from the
model registration. The source must belong to that exact job, module and
current photo operation, and its input lineage must still match. A mismatch
fails the read; no other module or similarly named slot is suggested.

The single row names the registered artifact and exact owner.
`requiresMapping: false` means ownership is known, not that the slot is
available. Check `rows[0].blocked`. An unblocked row has `blocker: null`
and one candidate with that `itemId`. A blocked row reports `damaged`
(missing or invalid registered GLB), `pending` (a current pending return),
or `accepted` (an active accepted return for the same lineage) and has no
candidates. The check does not expose paths, write data or create a candidate.

**Submit an exact Geometry return for human review.** Call
`asset_job_return_submit` with `projectId`, job `id`, `stage: "geometry"`,
the current photo `operationId`, `expectedRevision` from
`asset_job_get`'s `workflow.revision`, and one
`assignments: [{artifactId, itemId}]` entry from the mapping. The call
rechecks ownership, the current photo inputs and the managed GLB bytes.
It does not read the original inbox file or accept an alternate assignment.

A new submission saves a separate Pending copy in the same review queue as
a manual drop. It returns one ID in `candidateIds` and the updated
`workflowRevision`. The registered source and earlier approvals stay intact.
No MCP approval, stage change, shared-model or material submission is included.

A retry still requires the current revision and photo operation. A verified
matching Pending or active Accepted model for the same module, inputs and
SHA-256 yields a `duplicates` entry with its `candidateId` and no new
candidate or revision. A different current return blocks submission.
Rejected or displaced versions do not count as duplicates. Reselect the job
or return to **Assets** to show the new Pending result if Geometry was
already open. Review and approval are still explicit in the viewer.

**Geometry → Individual geometry** can register one local self-contained
GLB as a pending return for an exact module after a current verified photo
export. Drop one local GLB on the eligible module row or use its file picker.
Both paths use the same validated import: the row, not the filename or
current preview, determines the destination. Drops outside an eligible row
never go to another module or the general Assets queue. It requires the module's current Front (and its paired depth when
enabled); the remaining accepted color and enabled depth roles bind the
version too. The native app preserves the original GLB bytes, including
embedded materials, and includes the scoped return in project backups.
An identical non-rejected file for the same current reference lineage is not
duplicated. **Review model** opens the exact current pending model in the
native 3D viewer, including after backup restore without another photo export.
**Accept candidate** unlocks after the opened model is painted with at
least half the viewport's width and height visible and at least half its
rendered model pixels inside that visible area. The background does not
count. It stays unlocked for that preview so you can scroll back to the
buttons; closing it requires viewing the frame again. The wheel scrolls the
page over a clipped strip and zooms when at least half of both viewport
dimensions are visible. **Reject** does not rely on render readiness.
Both actions check the selected job, exact saved candidate, file hash and
current accepted references under the draft lease before saving a decision.
Reject leaves any previously accepted model active. A rejected file can be
submitted again as a new pending candidate; replacement of an accepted model
requires its own decision. Old files and decisions remain in history.
Neither action advances Geometry, modifies model bytes, or starts external
processing. Other formats, shared returns, and later stages remain separate.
A damaged pending GLB cannot be reviewed or backed up. There is no in-app
repair action for that file yet.

### Asset Studio Geometry: correct an accepted Module locally

In **Individual geometry**, **Correct in Module Workbench** starts from
one exact currently accepted, supported static Module GLB and its current
accepted references. It does not need another photo export. With a
current Pending Module version, review that version first. Shared Props,
Foliage and standalone Assets are not part of this action.

Choose a listed mesh and enter a short edit note, then use **Create
working copy** to make a new package outside the project. **Open in
Blender** explicitly requests the verified local Blender for the fresh
`working.blend`, not the original. Edit only vertex positions for the
chosen mesh and save that file; leave the other package members
unchanged. **Select saved copy** can reopen the exact package for the
current assignment. Opening the panel or making a copy does not itself
open the editor or alter the accepted model. Only one Module Workbench
background creation or submission runs per app process; closing the
panel does not start a second worker or kill the first.

**Submit saved edit for review** checks the package owner, job lifecycle,
approved parent, current references and exact files. Blender audits the
chosen positions and reopens the verified result; the returned GLB
preserves the original topology, UVs and packed material data.
Unchanged edits, another mesh, altered topology, UVs or materials,
and stale or damaged inputs are refused. Submission saves a separate
Pending correction in the existing Module review and history. The
editable folder remains outside the project backup.

**Review model** shows that exact correction. A valid visible Material
frame is required for **Accept candidate**; **Reject** does not need
one. Reject keeps the prior accepted model. Once accepted, only this
Module has a new active version; any dependent scene must be rebuilt
and reviewed separately. Old model, scene and export files are retained.
Neither action advances the stage. There is no new MCP tool, remote
provider, or general round-trip importer in this workflow.

Eight independent Linux checks used real Module corrections in stock
Blender 5.3.1. In two edits of one mesh, the saved positions changed,
while the original ten triangles, UVs and four packed image maps
were preserved. A rejected correction did not replace the active model.
A later correction changed the active model only after a visible
Material frame and an explicit human Accept. The old scene and delivery
became outdated only then. Archive and portable restore kept current
and pending history without rewriting the approved source.

The 1040×650 note field now focuses both on its first line and anywhere
inside the frame. An exact replaced output directory was refused
without creating the package there; a second background Blender job
could not start while the first was still draining after Close.
Late changes to the saved working file, archive lifecycle or approved
parent could not publish an old result. The opening check captured the
exact request, not a visible external Blender window. No Windows, Unity
or live provider was used. The full native run had 260 passed,
0 failed and 75 ignored tests.

### Asset Studio Geometry: build local foliage cards

For one retained Foliage master in Geometry, **Build local foliage cards**
requires current, human-accepted original Front, Back, Side and Top alpha
images. Missing or unsettled roles block that master, not its neighbors.
The build uses the original bytes, not thumbnails, and no depth, Tripo
or other provider. Each original is limited to 16 million pixels and the
four together to 32 million.

The 2048 × 2048 RGBA atlas uses the legacy four-tile aspect fit and
16-pixel RGB bleed without changing alpha. Each fitted tile must retain
both transparent pixels and pixels visible at the 0.5 cutoff: alpha
byte 127 is below it and byte 128 survives. A role that becomes invisible
when fitted is named and refused before Blender. Local Blender 5.3 builds
three planes with six directed faces (Front/Back, Side/Side, Top/Top).
Native validation checks the full GLB's 12 triangles, directed positions
and UVs, one-sided `MASK` material at 0.5, and decoded embedded atlas pixels.
The fixed card profile has no vertex colors or Base Color tint that could
alter the cutoff. BLEND and FBX are checked for file structure and SHA-256,
not a Unity material import.

A successful build stores **two linked Pending IDs** and six verified
files in `asset-studio-foliage/<job>/<item>/<operation>/`:
`foliage-atlas.png`, `atlas-map.json`, `foliage.blend`, `foliage.fbx`,
`foliage.glb` and `receipt.json`. The receipt pins both IDs and the exact
accepted image IDs, role context, dimensions and hashes. The job is
checked again before publication. The package and history belong to
project backup; building does not change decisions or advance the stage.

In **Local foliage cards**, use **Review atlas** and **Review cards** in
either order. **Accept atlas** requires the visible, actually painted
atlas; **Accept cards** requires visible pixels from the exact GLB in
**Material** mode. A placeholder, clipped sliver, blank frame, Clay or
Wire cannot unlock the corresponding Accept action. **Reject atlas** or
**Reject cards** does not need a qualifying frame. Either decision checks
all six sealed files and the four current accepted originals again under
the job's write lock, including their file identities before saving.
Review does not launch Blender, rewrite the package or advance the stage.

Accepting one role does not decide the other. The second Accept on the
same current package makes it the active pair; a newer Pending or half-
approved pair does not replace a still-current approved one. Reject
records only the chosen role and closes that pair without changing
another decision or the prior active pair. The untouched role is shown
as **Not reviewed** when the pair closes before its decision. **View atlas**
and **View cards** are read-only on the current verified active pair and
the shown closed pair. Earlier versions and their decisions remain in
history and backup. **Build another pair** is explicit and creates fresh
IDs once the latest current pair is resolved. Assembly and delivery can
use the intact active pair after both roles are approved; this does not
build a scene or export anything automatically.

**Over Project MCP:** call `asset_job_surface_run({projectId, id,
expectedRevision, mode: "foliage", itemId})` with the exact Geometry job,
current `workflow.revision` and Foliage UUID. No caller paths or other
surface-mode arguments. The result gives the two Pending IDs, operation
ID, resulting workflow revision, dependency fingerprint, relative
directory/receipt and typed file hashes and sizes. A fresh-revision
call with the same verified inputs reuses a pair still awaiting review
(`created: false`), even when one role has been accepted. If the latest
pair for those inputs has been resolved, an explicit call builds a new
one, retaining the earlier records and their files. Damaged saved
output is not replaced by replay. Changed accepted input IDs still
require a different pair. Build replies and optional
`asset_job_get.workflow.foliageCards` report separate `atlasStatus` and
`geometryStatus`, `reviewOpen`, `active`, and any human `atlasReview`
or `geometryReview`. A closed pair can still have one stored Pending
role; it cannot be accepted after the other role is rejected. GET's
`verification: "notChecked"` means even the stored `active` flag is not
proof of current inputs or intact files. There is no MCP review command.

**Generation verified on Linux.** Nine independent stock Blender 5.3.1
reopens of BLEND, FBX and GLB preserved packed atlas pixels and all six directed
face UVs. The atlas matched the unchanged legacy output, including the
alpha-128 case; alpha 127 and an alpha-128 pixel lost during fitting both
refused before Blender. The native Material preview painted a real
transparent hole. A newly accepted Front with the same decoded pixels
produced a new pair without removing history. Portable restore retained
the package; tampered or changed bindings refused without writes. Going
back after Blender had written its private BLEND prevented either Pending
artifact from publishing. This generation check did not cover human
decisions, foliage Assembly/delivery, Windows or Unity.

**Review verified on Linux.** At 1040 × 650, thin clips of the atlas and
cards did not unlock Accept. The real atlas and Material card pixels did;
blank, Clay and Wire frames did not. Returning to Material unlocked
Accept only after a new painted frame. The card viewer also rendered at
1300- and 1400-pixel window widths. Same-named masters were reviewed in
both orders. Across four operations, Reject and partial review preserved
the previous active pair; only a later pair's second Accept switched it.
Backups restored half-reviewed and fully approved states and their history.
Tamper with any of the six package files or four originals refused
without writes, including a late Front change while checking Top.
Review did not launch Blender. Foliage Assembly/delivery, Windows and
Unity were not part of this review check.

### Asset Studio Assembly: build and review a Composite scene

In **Geometry → Continue to Assembly**, Asset Studio opens the saved
**05 ASSEMBLY** stage for that job. **Refresh Assembly** rereads the saved
catalog, placements, master-specific blockers and scene status. Use
**Back to Geometry** to repair returns once any placement proposal is
resolved; navigation does not approve a model or start Blender.

Readiness checks every retained accepted master, even if it is not placed.
A Module needs the exact active accepted GLB and current required color
views and paired depth where enabled; the exported photo folder is not an
Assembly input. A Shared Prop needs its current accepted sheet and reviewed
separation, current original Front/selected Side and active human-accepted
material. Assembly uses that registered original GLB, not the untextured
partition or the reduced review proxy. Current pending views/returns or
missing, outdated or damaged required evidence block the relevant master.
Foliage uses the original full card GLB and atlas from one exact active
package with two human Accepts on the same operation. The four original
views and all six package files must still verify, even for unplaced
foliage. An unapproved, half-approved, rejected, stale or damaged pair
cannot substitute for this source. A replacement awaiting review does
not displace a still-current active pair. Prop Sets can check and export
independent masters without a placement plan. They do not build a scene.

For a ready Composite in Assembly, **Build scene from current placements**
uses the accepted nonempty plan, including any placements later reviewed
in Assembly. There is no second layout editor. Only placed masters are
loaded into Blender. The port uses the legacy
Blender XYZ Euler rotations in radians, translations and nonuniform scale.
The scene fingerprint pins every verified master’s candidate/artifact
identity, lineage and file digest, plus each instance's ID, exact master
and transform. Master and instance rows are sorted by UUID; the current
stage, workflow revision and descriptive placement notes are not part
of that fingerprint. The separate workflow revision still guards a write.

The local Blender 5.3 worker accepts the native static triangle GLB
profile with PNG/JPEG embedded for any images and no external resources.
The placed inputs are limited to 128 distinct masters and 768 MiB in total,
8,192 placed mesh nodes and 750,000 triangles. The bounded worker uses
private copies, bundled scripts and auto-execution off; the saved receipt
records report and output digests. The native GLB verifier checks output
structure, exact instance/master labels and mesh/triangle counts. With
placed foliage, the private native worker selects cutout materials by
declared master and placement IDs and the emitted mesh primitives, not
by a material's name. The verifier rejects foliage/solid material-index
sharing and checks the foliage GLB's one-sided `MASK` 0.5, decoded atlas
pixels and UV tile coverage. An opaque solid's matching display name
does not make it foliage. The approved atlas, card and receipt are pinned
with that master. A newly approved pair changes the scene input even if
its rendered pixels are identical. Blender availability, worker budgets
and final verification can still block a build with ready inputs.

A successful build saves one **Pending** scene at
`asset-studio-scenes/<job>/<candidate>/`: packed `scene.blend`, full
`scene.glb` and checked `receipt.json`. Inputs are checked again before
publishing. A current Pending blocks another build for those exact inputs,
even if its files cannot be verified. After rejection, or when a current
Accepted scene has no current Pending, **Build another scene** can use the
same inputs. It creates a new operation, candidate and folder. It does not
replace or reopen a previous candidate.

**Inspect scene** opens the exact current Pending's full GLB. **Accept scene**
requires a visibly painted model in that viewer; a blank or clipped strip
does not count. Closing or switching previews resets the check. **Reject
scene** does not require a visible frame. Both decisions and preview
opening verify the project, job, stage, workflow revision, accepted
masters and placements, and the immutable receipt, BLEND and GLB. Unlike
the old Electron Reject API, the native decision also refuses stale or
damaged custody. It does not run Blender or change any individual model,
placement or stage. **View accepted scene** is read-only and can remain
available beside a replacement that is still Pending or unverified.

Reject keeps the previous acceptance. Accept moves only this job's active
scene to the reviewed candidate. Earlier decisions and all three files
stay in history and verified backup. An old Pending V1 scene opens without
rewriting its files or inventing a human decision; new decisions update only
the saved scene index, not its receipt or model files. Export is a separate
action described below; review does not edit placements or launch Unity or
Tripo. This is separate from **Asset Sets** and its frozen layout.

**Over Project MCP:** `asset_job_validate({projectId, id})` reads native
readiness without a manual Prop `assetId`, Blender or writes. It reports
`ready` (inputs), `canBuildScene` (current stage/mode and slot),
`placementCount`, exact per-master issues and identifiers, and workflow
revision. `pendingScene` and `acceptedScene` are separate nullable
`{candidateId, status}` fields. Each slot is `pending` or `accepted`
when current and verified, `unverified` if current but its files fail
verification, or `stale` when the inputs no longer match. The primary
`sceneStatus`/`sceneCandidate` prefer the current Pending even if it is
unverified. With no current slot, status is `missing`, `stale`, or
`rejected` for a matching historical rejection; the latter is not a
file check and has no primary candidate ID.
The existing manual Prop validation signature is unchanged. Call
`asset_job_surface_run({projectId, id, expectedRevision, mode: "assemble"})`
with the current `workflow.revision` from `asset_job_get`. It accepts
no paths, manual assignments or inventory arguments. The response gives
the new operation/candidate IDs, revision, fingerprint, counts, and
project-relative output/receipt paths with byte counts and digests.
There is no approval call over MCP. `asset_job_get.workflow.sceneCandidates`
lists the saved `pending`, `accepted` or `rejected` versions, with
`review: {reviewedBy: "human", reviewedAtUnixMs}` after a decision and
`active: true` only on the selected accepted row. The workflow's
`sceneAcceptedCandidateId` is its saved pointer (or `null`), not proof of
freshness. These reads of saved metadata do not expose file paths or bytes;
use `asset_job_validate` for verified current scene status.

Eight independent Linux checks exercised the native and MCP paths with stock
Blender 5.3.1. Both saved only Pending scenes. Reopening the mixed Module
and Shared Prop fixture's BLEND and GLB showed three placements, five meshes
and 52 triangles. Both kept the original 1536×768 Base Color pixels rather
than the reduced proxy, with zero UV difference and at most 4.96×10⁻⁷
position error. Repeated Module instances shared their mesh data in the BLEND.
Restore to a new project kept the scene Pending. Placement notes did not
make it stale; a transform change did. Tampering with the GLB, BLEND or receipt
failed verification. A stage change after Blender wrote its temporary BLEND
prevented publication. A missing unplaced Module and Foliage both blocked
Build; Prop Set with zero placements had no Build. Windows and Unity were not tested.

Four independent Linux GPUI checks covered reading an old V1 Pending without
rewriting it. A thin clipped or blank view at 1040×650 did not enable Accept.
Changes to the GLB, BLEND, receipt or accepted inputs blocked the exact
review, even after paint. A separate check changed the managed BLEND during
the live Module read; the final check refused to save a decision. Same-input
rebuilds produced distinct scene IDs and decisions even with identical GLB
bytes. A damaged or rejected replacement did not hide the prior acceptance;
a later verified human Accept switched it. Backup/restore kept that later
acceptance, history and read-only View. View and review ran without Blender.
Windows and Unity were not tested.

### Asset Studio Assembly: review proposed placement changes

Composite Assembly accepts one Pending transform-only correction to the
verified accepted plan. On the exact job, choose **Refresh Assembly**,
then **Review proposed placements**. Compare the changed instances'
before/after position, XYZ Euler rotation in radians, scale, and any
confidence/evidence. The panel identifies each instance and master by ID
and shows up to eight changed rows per page.

Until the proposal is decided, any still-current accepted scene can
be viewed and its existing verified export folder opened. An intact
Pending scene for the accepted plan can be inspected read-only. Scene
decisions, new builds and new exports wait for the placement decision,
as does **Back to Geometry**. **Reject proposal** discards only the
selected proposal; this keeps the earlier placements, scene decisions
and export current if their inputs and files still verify. If inputs
can no longer be verified, Accept is unavailable; the same identified
proposal can still be rejected.

**Accept placements** rechecks the exact proposal, accepted plan and
verified input files. It updates only the accepted placement rows, not
the masters, images, materials, scene files or delivery history. Previous
scenes and deliveries tied to the changed placements are now out of
date, not deleted; their old decisions are retained. Use **Build scene
from current placements** explicitly, then inspect and decide on the
new Pending scene separately before exporting. Neither placement
decision launches Blender, approves a scene, or advances the stage.

**Over Project MCP:** Use the existing `asset_job_catalog_submit` with
`projectId`, job `id`, both current `expectedRevision`
(`workflow.revision`) and `expectedJobRevision` (`job.revision`),
`items: []` and a full nonempty `instances` table. Omit `assumptions`
entirely. Supply each existing instance ID exactly once with its
original `masterItemId` and explicit three-axis transform. Scale must
be positive and transforms representable in Blender. At least one
transform must change; confidence requires evidence, and unchanged rows
retain their metadata. Omitted, empty, duplicate or re-bound instances
do not repair the plan. Existing Composition semantics are unchanged;
Prop Set, adding/removing placements, Make instance unique and free-form
editing are outside this branch. No new tool or MCP approval is exposed.

`asset_job_get.workflow.instances` remains the accepted table;
`workflow.catalogProposal` holds the proposal and
`workflow.placementProposal` reports `{proposalId, status: "pending",
changedCount}` without checking the live files. The separate
`catalogProposalCurrent` flag checks the recorded base, not live
inputs. `asset_job_validate` reports
`placementProposal: {proposalId, inputsVerified, changedCount}` while
a proposal is present, without writing or running Blender.

Five independent Linux GPUI checks exercised the proposal and its
boundaries. Existing Accepted/Pending scenes with identical GLB bytes
and an earlier verified export stayed intact while decisions were paused;
the checked Open request was captured at the toolkit boundary. Reject
kept the accepted plan, while changed Accept staled both old scene slots
and the export without rewriting their files. Backup restored the exact
history in a new project. Twenty invalid or no-op requests wrote nothing;
an old panel could not decide an identical-value successor, and a
same-pixel reference replacement during verification was refused.
An explicit rebuild made a new Pending scene. Reopening its BLEND and
GLB in stock Blender 5.3.1 confirmed four placements and 32 triangles,
the unchanged repeated instance, zero UV difference and the exact
2048×2048 foliage atlas. The moved instance's corner error was at most
3.09×10⁻⁷. Prop Set still delivered three independent FBX files with no
scene. No Windows, actual file-manager launch, or Unity import was tested.
The full native test run reported 237 passed, 0 failed and 72 ignored.

### Asset Studio Assembly: make one Module instance unique

In Composite **Assembly**, use **Make instance unique** for one existing
placement of a repeated, currently accepted Module with depth disabled.
The list shows saved XYZ and the end of the exact instance ID. Select a
row to see its full ID, current master, placement evidence, and which
position, rotation and scale will be kept. **Choose another** or
**Close** before confirming does not modify the catalog.

**Confirm unique copy** rechecks the exact job, catalog, instance and
approved files. It copies the unchanged approved color images and
model into separately owned records and assigns only the selected
placement to the new master. Its ID, transform and evidence stay the
same. Other placements keep the original Module. Approval of the
unchanged copied bytes is recorded as inherited from the earlier
approval, not as a second review by a person.

The old scenes and exports are retained but no longer current for the
new ownership. Explicitly build and review a new scene before exporting.
Creating the copy does not run Blender, approve a scene or change the
stage. To edit the copy without touching the original, return to
Geometry and use **Correct in Module Workbench** on its own row.
Prop Set, Shared Props, Foliage, depth-enabled Modules and copies of an
already inherited master are not supported by this action. It is native
UI only; the placement-only MCP proposal still cannot change ownership.
The paired Linux suite passed 262 tests (76 ignored). At 1040×650 an
independent GPUI run selected one of three placements with the same
master, built and reviewed a new scene, then edited only the copy in the
Module Workbench. Blender 5.3.1 reopened the resulting scene and edited
model; a one-vertex edit changed only the chosen instance, with no UV or
map changes. Earlier scene and delivery files stayed intact. The three
independent scenarios also covered stale, damaged and cancelled requests
and a cold reopen after portable restore. The Project MCP registry still
advertises the same 69 tools.
This does not validate an OS editor window, Windows or Unity import.

### Asset Studio Assembly: export accepted files

In **Export files**, choose **Export accepted scene + models** for Composite
or **Export independent models** for Prop Set. Every retained, verified master
gets its own FBX and GLB in the desktop export, including unplaced masters.
The source is the exact accepted Module GLB, original human-accepted
Shared Prop material GLB (not the smaller review proxy), or full card GLB
from the verified, twice-approved foliage package. Missing or unverified
approved foliage blocks the export in either mode, not just that row.

Composite requires an intact, current human-accepted scene. It copies that
scene's packed `scene.blend` and linked full `scene.glb` exactly; it does
not rebuild the scene. The accepted version can still be exported while a
separate scene replacement is Pending, even if that replacement is unverified.
A Pending placement proposal is different: it pauses new exports until
review; a Pending scene alone is not exportable. Prop Set has no scene or required
placement; any saved placements are manifest metadata, not applied to the
standalone models.

The local Blender 5.3 worker exports the individual masters in order from
private checked copies. The native profile uses static triangle GLB with
embedded PNG/JPEG images; this is not a separate texture extractor. Export
checks the stock worker report, exact files and SHA-256, FBX structure and,
when requested, GLB structure and mesh/triangle counts. The limits are 128
masters, 768 MiB of master inputs, 2 GiB of payload and a ten-minute staged
export budget. The writer rechecks the current inputs and revision before
publication. It does not change existing model files, decisions, stage or
workflow revision.

Each explicit success creates a fresh managed folder, **not a ZIP**, at
`asset-studio-exports/<job>/<operation>/`. It contains `manifest.json`, a
safe named subfolder with the full UUID of each master, and the scene files
for Composite only. The manifest records exact accepted inputs and optional
scene, placements, relative files, source and output hashes, byte counts,
worker report digests and any warnings. For each foliage master the bundle
also includes its original verified `asset-<name>-<UUID>/textures/foliage-atlas.png`
and one root `README-foliage-Unity.txt` for the whole bundle. Both are
required even with `glb: false` or only unplaced foliage, and both are
hashed manifest entries (`png` / `txt`). Source views and the atlas map
are not delivered. The README explains manual Base Color, alpha clipping
and culling setup; it is not an import test or automatic Unity material
setup. Project backup/restore includes the registered manifest and files.
Reopening Assembly can show the newest
intact export matching the exact current inputs and accepted scene; an
older verified matching export can be shown if the newer one no longer
verifies. **Open export folder** rechecks the displayed operation and its
nested file set before opening it; it doesn't choose a different folder
or run Blender. A missing or altered loose atlas or README blocks that
package even when its FBX is intact. The delayed Open also rechecks the
verified input file and directory identities before dispatch, without
rehashing large inputs on the UI thread. Export alone never opens
anything. There is no CMD or Unity launch, placement editor or Tripo
request here.

**Over Project MCP:** `asset_job_validate({projectId, id})` reports
`canBuildScene`, `canExport` and `exportBlocker` separately from the
inputs' `ready` and scene statuses. Both action checks require current,
verified foliage with both human reviews, when present; Composite export
additionally requires the current accepted scene. Call `asset_job_export({projectId, id, expectedRevision, glb?})`
using the saved Assembly job and its current `workflow.revision`. The
`glb` flag defaults to `false` here: FBX is always included, optional GLB
applies to all masters and to the Composite scene; Composite always gets
the accepted BLEND. The response contains `operationId`, `exportId`,
project-relative `directory`, `manifestSha256`, `manifestBytes` and the
typed `manifest`. Manifest paths are relative to the delivery folder; no
caller paths, absolute source paths, file bytes or raw Blender logs are
returned. MCP has no command to open the folder or decide review.

**Solid-only delivery verified on Linux.** The desktop FBX + GLB actions
and both MCP modes passed: Composite returned 4 payload files by default
or 8 with GLB, copying the
exact accepted scene even with a damaged Pending replacement; Prop Set
returned 3 or 6, with no scene or placement transforms. In 33 independent
Blender 5.3.1 file reopens, the exports preserved the packed 1536×768 original
Base Color and UVs. Two same-named masters stayed separate, and a valid
unplaced master was included. Both delivery modes restored in new projects.
Four late Blender aborts published nothing. Before Open dispatch, the native
UI rechecks file identities captured from verified project handles off-thread
and the exact nested delivery and accepted-scene file sets, without rehashing
large files on the UI thread. Late edits to those dependencies and navigation
prevented dispatch. QA intercepted the OS open request; Explorer, Windows and
Unity were not exercised.

**Foliage Assembly and delivery verified on Linux (5/5 scenarios).**
The actual Composite Material view showed and picked the opaque solid
through a foliage hole; the same-named solid stayed opaque and double-sided.
The scene was separately accepted by a human. Twenty-one independent
Blender 5.3.1 reopens checked the linked scene, UVs and packed original
atlas pixels. Without/with GLB, the Composite fixture delivered 8/13 files
and Prop Set 4/6, with exact loose atlas hashes and one verified README
in each bundle. A same-named unplaced foliage master was included only
in delivery, not the scene. Both modes restored to new projects.

An intact active pair remained usable in the open project when its
dormant replacement was damaged; cold open rejected that damaged
indexed history. An accepted atlas changed after Blender had written
a real FBX, and no bundle published. Eight Open failures, including late
changes to checked sources and loose files, did not write or dispatch.
A separate Check could find an older verified package; the original
Open never switched packages. QA intercepted the OS open request;
Windows Explorer, Unity import and providers were not exercised.

### Asset Studio job archive and restore

In **Assets → Asset Studio**, open the saved Composite or Prop Set job.
Close any open editor or review and finish active work first. **Preview
archive** shows its name, exact ID, mode, saved stage, retained catalog
master count and whether a Planner task links to it. This is a read-only
check, not a check of every saved file. It is valid for two minutes.
Choose **Archive job** to remove only that job from the active list, or
**Cancel** to leave it untouched.

In **Archived jobs**, select the exact row by ID and choose **Restore job**.
Use **Refresh archive** if the check expired, then select the row again.
After restoring, choose **Back to active jobs** and open the saved job to
continue at its original stage. Restore does not open a stage or model for
you. Planner retains the same link; archiving a job is separate from
archiving a Planner task.

Each save checks the exact project and job or archived row under the
normal Asset Studio write lease. Closing the view before the save is
admitted cancels the queued write; an admitted atomic save can finish
without taking you back to that view. Archive and restore change only
the job index, retaining both IDs, candidate history, approvals, files
and links. They do not regenerate or delete assets. Restoring is not
a repair for missing or damaged files.

Archived rows reserve their IDs and count toward the same 128-job project
limit. They are excluded from active Project MCP lists and production
actions; there is no fallback to another job or a manual Prop card.
`asset_job_get` tells you to restore the archived job. Read fresh job and
workflow revisions after restore; a previously checked decision cannot be
reused just because the assets are unchanged. The archive marker does not
change accepted catalog evidence. Portable backup retains archived jobs
and their normally managed files and receipts under the same checks.
Disposable photo-export folders are left in place but are not added to
portable backups. Archive and restore are native UI only, not the legacy
MCP delete/restore tools, and do not launch Blender, Unity or a provider.

Four independent Linux checks used real headless GPUI actions at
1040×650 and the stock local Project MCP stream. Preview and Cancel did not
edit the project, and archiving did not discard an unsaved image prompt.
A linked Assembly job kept its accepted scene, Pending replacement and
previous verified delivery. A same-name active job could still export.
After a separate-process restart, the original project and a portable
copy with a new project ID each retained 81 checked file records and
the exact Planner link. Assembly opened only after an explicit Restore
and Open, without regenerating the scene. The portable copy added only
the normal empty lock on its first Restore.

Old revisions and checked folder actions did not survive the archive
cycle. An export that had already written FBX and GLB in Blender 5.3.1
scratch storage still refused to publish after archive and restore;
no new bundle or index entry remained. Folder opening was checked at
the toolkit request boundary, not in an OS file browser. Windows, Unity
and live providers were not exercised.

## Native reversible character archive

In **Characters**, **Archive…** opens a confirmation for the selected card
and its exact ID. **Archived characters** lists retained cards; explicitly
choose **Restore…** and confirm. Restoring returns the card to the active
roster without selecting it or opening its saved stage. The card keeps
its sources, production stages, review versions, approvals, exports, and
linked Planner or Gallery record IDs. A Planner link to an archived card
shows which card to restore instead of creating or opening a substitute.

The project MCP exposes `character_list_deleted`,
`character_delete_preview` (mode `archive` or `restore`), `character_delete`
and `character_restore`. The latter two require the preview SHA-256 for
the same project, character, saved metadata and production/review indexes.
These tools never delete or move payloads. Archive shares short leases with
production and review writers. Restore retires old write proofs before making
the card active; an interrupted restore can be retried while the card is
still archived. Portable backups still verify and retain archived contents,
not just the active roster. This is native project storage, not a conversion
of the Electron's Deleted tab or SQLite records.

On Linux the native 1040×650 flow verified explicit cancel, archive
and restore of one of two identically named cards and a separate explicit
reopen of its saved Review stage. Cold portable restore retained the exact
source image and model version. Independent stock stdio clients verified
the persisted Planner link across archive/restore, rejection of a prior
preview and of replay from a second folder with the same project ID, and
all 72 previous tool descriptors unchanged. Windows and live services
were not exercised.

## Native character production, stages 1–16

The sixteen legacy keys are retained in the native **Production route**.
Steps 1–7 cover source references, color views and grayscale depth maps,
manual Tripo mesh and segmentation handoffs, and separate head/body inputs.
Tripo remains manual; use the local file or supported ZIP importer on the
intended row. All approved downstream mesh-slot previews use self-contained GLB.

Step 8 runs the existing Blender 5.3 surface helper on byte-verified copies.
It inventories connected components from both sources, requires an explicit
non-overlapping partition, verifies unchanged source surfaces including UVs,
and saves a packed BLEND baseline, group FBXs, and mesh/partition guides.
Assign components through exported JSON and inspect the color-coded overview
before approving. No legacy Blender write MCP, component inspection tool, or
automatic reassignment/partial carry-forward is advertised. Reopen level 8
to repartition explicitly; old groups and references remain in history.
Step 9 saves separate front/back reference pairs per verified group and
packages them with that group's FBX and guide PNGs. Reference generation is
manual. Backups preserve originals and derived files with byte checks.

**Stage one textured GLB over Project MCP.** In the active **Assembly and
head fit** stage, read `guided_workflow_get(id)` for `textureReturnStaging`.
It lists the saved `revision`, `partitionSha256`, and exact `groups` rows,
with `byteVerification: "notChecked"`. Use the exact `group` key with status
`empty` or `rejected`; `pending`, `accepted`, and `history-full` are blocked.
Then call `guided_texture_return_stage` with `projectId`, `characterId`,
`expectedRevision`, `expectedPartitionSha256`, `group`, `relativePath` and
`expectedSha256`. Put one self-contained `.glb` up to 192 MiB directly in
`production-model-inbox/`. It must use embedded Base Color on a mesh.

The call verifies the exact saved inventory and partition receipts and the
selected group FBX. It uses the stored source binding; Blender's `head` and
`body` receipt hashes are matched by role. The current managed inputs are
sufficient after backup restore: the derived Stage 9 handoff folder is not
required. There is no filename, viewer, or other-group fallback. Stale
requests and occupied slots are refused even if the file hash matches.
The result records `status: "pending"`, the new `revision` and artifact
hash, bytes, format and triangle count. Matching geometry is not verified
(`geometryMatchVerified: false`), nor are Tripo origin or external delivery.

If Production was already open, go to **Characters → Production** to reload
that exact character; there is no live watcher or automatic preview. The
same-character reload clears stale feedback for a newer Stage 10 revision,
but keeps the notice on the same revision. Use **Preview GLB**, then
**Accept GLB** or **Return for changes** in the UI. This preserves separate
manual approval. Intake and native preview do not launch Blender and do not
build, fit, approve or advance the assembly.
The Stage 10 intake passed against real Blender 5.3.1 receipts and an
independent Linux headless GPUI check for Pending, manual review, history
restore, and same- versus newer-revision notice handling.

Step 10 takes explicitly assigned self-contained GLB texture returns. The
bundled Blender surface tool verifies same-winding triangle correspondence
and corner UV transfer against the frozen baseline. The head-fit tool moves
all head-source groups with one explicit transform; the saved candidate is
reopened and body transforms, mesh geometry and materials are checked. The
native UI displays separate previews for assembly and fit, and requires a
human to approve the exact fit before marking the stage complete. Windows and
live Tripo returns have not been tested for this route. Steps 11–12 derive
a mesh-only FBX only after that approval. A second Blender process reopens
the exact files and covers every triangle plus textured-baseline preservation.
The rig handoff writes only a local FBX, instructions and a SHA-256 receipt;
it does not submit a remote job. The Stage 11 receipt compares the numeric
value of the fixed position tolerance, `0.000025`, also written as `2.5e-05`
by Blender. Positional error limits and the other proof checks are unchanged.
The offline four-triangle fixture on Blender 5.3.1 Stable passed mesh-source
verification and wrote the exact local rig handoff; a same-size corrupt
FBX was still refused. On Linux headless GPUI, generating the verified FBX
opened the existing Stage 12 handoff screen without creating or sending
a package. On the same offline Blender 5.3.1 fixture, Stage 13 restored
materials and saved the BLEND and mapping receipt from revision 67 at
revision 68. The origin revision remains unchanged and must precede the
stored revision; tampered input or proof is rejected. Restoration alone
creates no audited candidate or approval. The separate Stage 13 Blender
audit now runs with the verifier and its three bundled Python modules in
its own temporary directory, with the existing checks unchanged. The
offline fixture passed the audit on Blender 5.3.1: it saved the audit
receipt and rest-pose GLB at revision 69 (four triangles, three bones,
twelve weighted vertices). Linux headless GPUI confirmed that approval
remains manual and requires opening the preview first; it did not approve
the rig. Separately, the original synthetic 16-step native test passed
on Blender 5.3.1 Stable. It explicitly approved the audited return,
repaired Base Color and Normal maps, capped only over-limit weight rows,
refused a tampered final candidate, exported byte-identical GLB and BLEND,
and checked backup restore and earlier-stage reopening. This is offline
fixture evidence, not a Windows, Unity import, live Tripo, user-asset or
animation deformation test.

Step 13 accepts a binary FBX-only return,
requires a real single-armature skin with normalized weights, and restores
the baseline surface via an exhaustive oriented triangle match.
Independent reopening checks the original rig core, surface hashes, material
graphs and image payloads. The app previews a rest pose, not animation
deformation quality; returning GLB/ZIP, live Tripo, and Windows are not
verified. Step 14 supports explicit, same-dimension PNG replacement of a
standalone Base Color or tangent Normal map, or an audited keep-original
decision. A separate reopen audit checks the exact packed image, the other
materials and geometry/UV/skin/action preservation. Before and after use
separate rest-pose previews and human acceptance. Mask painting and
procedural or shared-slot repair are not native here.

**Manual Character Workbench correction (Stage 14 only).** In the selected
character's active **Repair textures** stage, **Save Workbench copy**
creates a new folder outside projects/backups with an editable
`working.blend` and a `character-workbench.json` binding. The copy
initially matches the exact approved returned rig or later accepted
Workbench source. It does not overwrite the original or launch anything.
**Open working copy in Blender** acts only on the fresh, unedited copy
just saved for that character and revision. It checks the source, folder,
files and executable again before requesting a local Blender 5.3 process
with auto-execution disabled and private editor settings. Use an absolute
`AETHERFLOW_BLENDER` path or an eligible Blender on the app's absolute
PATH entries. This does not use a file association, open the managed
original, or launch a second tracked process for that copy. The status
reports process start, not a confirmed editor window. If the copy,
selected character or revision changes before launch, the request is
refused and the saved folder is kept.

Save your texture edit to that copy, then choose **Submit edited copy**.
The current folder can be prefilled; after reopening Production you can
select the saved folder manually if its exact binding still matches.
Only the pinned manifest and ordinary bounded `working.blend` are
accepted for the same project, character, current revision and source.
The independent Blender audit reads a private snapshot, accepts supported
changes to packed Base Color or tangent Normal maps, and verifies the
protected geometry, UVs, skin and material state. The copy and managed
inputs are rechecked at publication. A successful audit stores the
edited BLEND, a rest-pose GLB and its audit as one **Pending** correction,
not an approved texture stage. Save and Submit are blocked while the
correction awaits review.

**Preview correction** checks and displays the exact saved GLB.
**Accept Workbench correction** requires a visibly painted Material
frame for that candidate, revision and viewer. A blank/clipped view
does not count; closing or switching previews clears the gate.
**Return correction for changes** does not require a painted frame.
Both human decisions recheck the exact saved correction and its
authority without running Blender. Reject keeps the previous parent and
its history; Accept changes the approved Workbench source only. These
actions do not approve **Repair textures** or enter Stage 15: its own
audit and human approval are still separate. The external scratch copy
is not a project backup; the indexed returns and audit history are.

In 4 independent Linux GPUI checks, the verified Open
request targeted only the saved local copy; late changes or navigation
canceled dispatch. Stock Blender 5.3.1 edited and
independently reopened the BLEND and GLB for two distinct 16×16 Base Color
edits, preserving alpha, Normal, geometry, UVs, skin and weights.
At 1040×650, a clipped or blank Material view did not enable Accept.
Reject kept the first audited version; a fresh painted view was required
to accept the second, which became the source of the next copy.
A new-project restore retained both decisions and exact evidence.
A same-titled character or project could not use the bound package.
Geometry edits and damage to the BLEND, GLB or audit were refused.
A later save to the editable copy, after a real audit had produced preview
and proof, refused publication without managed writes. The route stayed in
Stage 14. QA captured the checked editor request, not an external Blender
window; Windows, Tripo and Unity were not tested.

Step 15 audits an unchanged four-influence-compliant source or produces a distinct capped
candidate. Independent reopening verifies every expected row and all
unrelated mesh, PBR, rig and animation data. Approval is manual and the
preview is rest-pose only. Step 16 creates a rigged, self-contained GLB
from the exact approved master on a disposable copy. The exporter reimports
the actual GLB. A separate process compares oriented triangles, UV and normal
accessors, every positive joint influence, source-world joint/rest and inverse
bind matrices, used material channels and sampled bound clips if present.
The accepted package includes the separately reopened, byte-identical editable
BLEND, GLB and SHA-256 manifest with independent evidence. The preview loads
the actual GLB; the operator accepts it before the package can be saved.
After approval, the package is also available directly from Characters. Both
artifacts and evidence survive backup; reopening an earlier stage invalidates
approval, not historical bytes. The weight exporter pins a reviewed glTF
module hash (native QA: Blender 5.3.1 RC); it fails closed on other unreviewed
builds. This is format and Blender validation, not a Unity editor test.
After Stage 16 approval, **Export bind-pose FBX** or **Export FBX with
clips** offers a separate interchange package without changing the existing
GLB delivery. The exact weight master is preflighted and copied, then
Blender independently reopens the FBX. The verifier checks world-space
geometry, winding, per-corner UVs/normals/material assignments/skin weights,
armature hierarchy and rest transforms, and base-color/normal image content.
For animation, the approved single-rig skeletal actions are baked at
integer frames. The reopened clip set, frame rate, duration and every
covered bone transform must match; FBX normalizes clip start time, and
the report records that mapping. This is not exact editable key interpolation,
NLA, object/material animation or driver preservation; unsupported master
content is refused rather than silently omitted. The separate JSON material
reference contains exact GLB PBR map bytes for manual use because FBX nodes
are not a full PBR interchange. SHA-256 evidence is included. Unity import
was not tested.
After approval, **Export static OBJ + MTL** restores the Wavefront delivery
outcome from the production screen. It exports the exact approved GLB geometry
in rest position, with UVs, per-corner normals and the external image files
referenced by MTL. A separate Blender process reopens the OBJ and checks
triangle and material counts, bounds, UV/normal coverage and local map
decoding. OBJ does not carry a rig, clips or the full GLB PBR material model.
The legacy general-purpose managed `blender_export` MCP and other legacy
Blender write MCPs remain unported; this UI command is not their equivalent.

## Native asset batch intake

**Assets → Import models** accepts GLB, static binary FBX, direct OBJ, and local ZIP.
Dragging in files and pasting one absolute path per line use the same
queue. Rename each row, choose Prop or Modular, and confirm once. Importing
1–16 models (up to 1 GiB including originals and derived GLBs) publishes only
after all inputs and previews are ready. A bad or duplicate model leaves
existing cards unchanged and keeps the queue open. The duplicate check
covers exact GLB bytes in the queue and existing Current/Candidate/Previous.

FBX needs embedded PNG/JPEG. OBJ accepts safely referenced local MTL and
PNG/JPEG base-color maps kept with the selected model, subject to the same
closed-package MTL subset as Production. Both use a Blender 5.3-verified
GLB for review and retain the precise original files and their paths in
the card and backup, even after a later review revision. Approval remains
separate. ZIP must contain exactly one FBX, GLB or OBJ entry. The same
closed-package limits apply to an archived GLB, binary FBX, or OBJ with
MTL and base-color maps. OBJ dependencies are resolved by exact,
case-sensitive paths within the model's archived folder. No archive paths
are extracted onto the filesystem. The original archive, exact entry name,
used original model/dependency files, and verified GLB all survive backup
and restore. Additional OBJ map channels, external FBX textures, rigged FBX
and plain glTF are not supported by this route.

The new asset cards share an import-batch ID and can be filtered together,
but retain distinct reviews and export histories. Batch membership is backed
up as catalog data; the existing read-only asset MCP returns the same
native cards without local source paths.

## Native Assets → Model Review version comparison

**Compare Current and Candidate** inspects the two distinct saved
revisions of the selected Asset card. It opens a read-only rest-pose
overlay: Current uses its materials, and Candidate is a blue wireframe.
Both use one shared camera and retain the transforms from their files.
Current can occlude Candidate edges. **Hide wire** shows Current in the
same view; **Close comparison** returns to the previously selected
revision. No revision is approved, restored, or changed by comparing it.

The mode verifies the exact project, card, both review records, and both
GLBs. A changed input cancels the comparison instead of falling back to
another revision. Comparison is limited to supported self-contained GLBs
and a combined 256 MiB encoded size. Previous, cross-card comparisons,
and synchronized BLEND or FBX playback are not covered.

If each GLB has one supported skeletal clip with the same explicit name
and exactly matching raw start and end times, **Play both** starts one
shared clock. Clips must start at zero. The end of the shared interval is
rounded down to a whole millisecond. Pause and timeline controls apply to
both versions together. The time display only advances when both poses
are drawn; a failed sample leaves the last complete frame unchanged.
**Rest pose** restores the authored view rather than sampling frame zero.
If motion cannot be matched or exceeds the comparison budget, the panel
explains why and keeps the static comparison available. Nothing is
written, sent, exported, or automatically approved.

For the initial static rollout, the Linux suite passed 282 tests
(78 ignored). Three independent
native 1040×650 checks used two real Blender-authored GLBs to verify
unchanged framing, moved and coincident landmarks, front/back occlusion,
pixel-identical Hide, return to the exact original selection, rejection of
damaged or replaced files, and cold reopen of original and portable
projects. All 69 Project MCP definitions are unchanged. This check did not
require Blender at runtime; Windows and Unity were not exercised.

The synchronized rollout passed 284 Linux tests (78 ignored), four new
native 1040×650 comparisons, and three earlier static comparisons. Real
Blender-authored clips independently matched both poses at one presented
time. A Candidate sampling error preserved the previous picture and
timestamp, while unsupported pairs still opened at rest. The single-GLB
Workbench sampler and all 69 Project MCP definitions were unchanged.

## Recover an already registered final character delivery

A managed project's normal Stage 16 **Export final package** registers the
exact approved GLB, editable BLEND and validation report before copying
them outside the project. The entry points to immutable already stored
members rather than that outside folder. In **Characters → Saved deliveries**,
choose the recorded revision and **Save copy…**, then explicitly confirm
an existing outside folder. This recovers the same package and manifest
even after the original copy is lost or the production route is reopened.
The app verifies the members and publishes a complete new folder without
overwriting another. It does not rerun Blender, open an earlier stage,
change which version is approved, or touch an existing outside copy.

The history is per character, does not store destination paths, and retains
up to twelve distinct issued final packages without duplicating the source
models. Portable backups include the exact receipt and verify the referenced
project files. A cancelled or failed outside copy does not erase the ready
entry. Existing unregistered exports and FBX/OBJ packages are not recovered
by this screen; the legacy generic export API is not enabled by this change.

An extended Blender 5.3.1 run checked deletion of the synthetic outside
package, reissue after reopening an earlier stage, and byte-identical
portable recovery in a different project ID. The native Linux pointer
run at 1040×650 checked cancel and explicit copy from the restored project,
all three file digests, and no change to the production or delivery index.
Windows and Unity were not exercised.

## Native Character UV region mask

The existing Electron `blender_uv_surface` tool has a native **mask** mode
for the exact current managed Character **Texture repair** BLEND (Stage 14).
Read `uvRegionMask.commonArguments` from `guided_workflow_get`, then name one
exact scene mesh and UV layer, request dimensions, and supply a material
or exact face IDs. If both selectors are present, all explicitly requested
faces must belong to that material. The mask is a binary grayscale PNG
using the mesh's indexed UV triangles; out-of-tile UVs and unverifiable or
superseded sources are rejected. Blender runs locally on a verified copy.

The result includes project-relative paths and checksums for the saved PNG
and its receipt, with source, topology, selection and pixel-count proof.
Identical requests reuse the same receipt. The pair is included in portable
backups and does not change the BLEND, current stage, or approval. An
archived card keeps its masks but cannot create new ones. This does not
restore UVs or corner normals, and is not a general Blender command runner. If unselected faces share the same UV
texels, painting those texels elsewhere will also affect those faces; a
face selection does not separate overlapping UV islands.

With Blender 5.3.1 the 64×64 synthetic reference mask matched the Electron
pixels exactly. A second real Stage 14 fixture exercised the production
MCP descriptor, exact scope, same-mask replay, unchanged source and route
files, invalid selections, corrupt PNG backup rejection, and cold portable
recovery. The previous 76 MCP descriptors remained unchanged. This check
did not use Windows, Unity, or a live provider.

## Native Character UV surface snapshot

The same `blender_uv_surface` tool accepts mode **capture**. Read
`uvSurfaceCapture.commonArguments` from `guided_workflow_get`; only the
exact current managed Stage 14 Character BLEND and version are accepted.
The snapshot records indexed topology fingerprints, named UV layers and
their corner coordinates, active/render UV selections, material slot names
and face assignments, and corner normals. It does not contain a second
model, textures or pixel edits, and does not change approvals.

The result gives the project-relative files, receipt and per-mesh summary.
A repeated identical capture reuses the saved entry. Snapshots are kept
with their exact Character, verified in backups, and restored as data only.
The app refuses outdated approval, a pending Workbench correction and
an archived Character. Capture itself does not restore a surface onto
the model.

With Blender 5.3.1 the two-mesh fixture matched the legacy UV coordinates,
material bindings and corner normals within 1e-10. Another actual Stage 14
project verified the MCP capture and mask modes, deterministic retry, and
byte-identical portability after archiving. The BLEND and stage were
unchanged. No Windows, Unity or live provider was used.

## Native Character surface restore candidate

The same `blender_uv_surface` tool accepts mode **restore**. Start with
`uvSurfaceRestore.commonArguments` from `guided_workflow_get` and supply
the exact same-Character capture `snapshotId`. The current approved Stage
14 BLEND must have the same object set, positions, edge topology, indexed
faces and corner order. The worker applies the saved UV coordinates and
layer order, active/render UV selections, data-linked material bindings
and normals to a disposable candidate, then independently reopens it.
It verifies the restored state and protected geometry, rig, weights,
animation, graphs, textures and other scene properties before publishing.

The result is a separate `candidate.blend` and receipt with exact digests.
It is available as a project file for manual review and in portable backups.
This operation does not accept a replacement, set Current, or move the
stage. Repeating the exact request returns the already verified file.
External dependencies, shared mesh datablocks and empty/object-linked
material slots are refused. An older multi-layer native snapshot without
UV layer order must be captured again before restore. This is not a
topology remap or a claim that the model looks right in Unity.

## Native Character Model Review viewport capture

Character Model Review exposes distinct orthographic **Front**, **Right**,
**Left**, **Back** and **Top** presets plus free **Orbit**. Right keeps the
old positive-X Side view; left looks from negative X. Top looks straight
down +Y and fits X/Z without using the model's height to frame the view.
These controls change the displayed camera, not the current model,
candidate, review outcome, or production stage. The native `viewer_set_view` command waits for a verified painted frame
in the separately opted-in Character Review window.

**Save viewport PNG** saves only the fully presented **Material** viewport
of the selected character in Model Review. It uses the pixels already
drawn, not a second render or a desktop screenshot. Wait for the view to
settle after changing the camera, slot, window, or entering the page. A
changed source or view cancels the save without replacing a previous
capture. This does not save other panels, open a provider, mark a decision,
or update a model revision.

**Open latest saved PNG** verifies the newest saved capture for that
character and opens its exact image. It does not silently substitute an
older PNG when verification fails. Each capture has its own folder with
a PNG and a receipt. Verified project backups include both. Captures
retained after restoring a portable copy are historical records of their
original source; opening one never restores a slot or grants permission
to save a new frame from that historical revision.

The local Project MCP tool `viewer_capture_read` can read an existing
capture. Call `mode: "latest"` with the exact `projectId` and
`characterId` for validated metadata only. Call `mode: "read"` with
those IDs, the selected `captureId` and `expectedPngSha256`. Read returns
metadata followed by one standard MCP image containing the original PNG
(up to 12 MiB before encoding). An earlier capture can be read explicitly;
neither mode silently substitutes another valid capture for a damaged
one. Discovery uses only packages still in the character's saved capture
directory; it cannot detect an entire package erased outside the app.
A portable project's current ID scopes the call. The original project,
source slot, and revision SHA are shown as history, not permissions.
Neither mode opens Model Review, asks it to render or capture, writes to
disk, or returns any filesystem path.

### One local request for an already open viewport

In ordinary Character Model Review, wait for the **Material** view to
settle and choose **Arm one local request**. This offers that exact
painted frame for up to 60 seconds. A local Project MCP client may call
`viewer_capture_request` in `offer` mode with the exact `projectId`
and `characterId`. For `submit` and `status`, use the matching
`offerId`, one client-generated `requestId`, `slot`, and
`expectedRevisionSha256`. A submitted request does not authenticate
the caller or prove the window acknowledged it. It does not navigate
the app, adjust the view, or save an image.

In the same view, choose **Save requested PNG** or **Decline**. The
ordinary **Save viewport PNG** does not consent to an agent's request.
Moving the view, changing the project or revision, or replacing the
exact model cancels the offer; a closed or interrupted app does not
acknowledge or replay it. An expired or superseded request cannot be
reused. The app can verify a completed reply only against the exact
reserved PNG and receipt, never by substituting the latest capture.
Once `status` returns the exact `captureId` and `pngSha256`, use
`viewer_capture_read` for the PNG. The in-flight offer is not
backed up; the ordinary committed PNG and receipt are. This is a
consent-gated native alternative to the legacy live `viewer_capture`
command, not compatibility with legacy command IDs or remote control.

The local request rollout passed 293 Linux tests (78 ignored), three
independent native GPUI checks at 1040×650, and a separate cold native
run. Two independent MCP processes competed for one armed capture, and
the PNG saved after native consent matched every pixel of the painted
frame. Changing the view, source file identity or window blocked stale
requests even after encoding. A portable restoration preserved the
capture, not the request. The 70 earlier MCP descriptors are unchanged;
the catalog adds only the local request tool. Windows and Unity were
not exercised.

The MCP retrieval rollout passed 290 Linux tests (78 ignored) and 61
independent assertions with real stock stdio processes. These checks used
native captures from original and portable projects, matched original
PNG bytes, and rejected changed PNGs, receipts, and mismatched scopes.
The prior 69 descriptors were unchanged; the catalog adds only the
read-only retrieval tool. No GUI or external provider was launched.


The final Linux suite passed 287 tests (78 ignored). Five independent
1040×650 GPUI checks compared every pixel of the saved 328×422 Front
and Side view to the drawn viewport, checked all three supported roles,
rejected in-flight and corrupt inputs, and reopened both project copies.
A real pointer click on a partially faded viewport saved nothing; the
same control saved the settled view. All 69 Project MCP definitions
remained unchanged. The physical OS image viewer, Windows and Unity
were not exercised.

## Native Assets → Workbench

In Model Review on an asset card, choose **Current** or **Candidate**, then
**Inspect in 3D Workbench**. The project, card, live slot and exact SHA-256
are checked before the read-only GLB is shown and before returning to Review.
The Workbench labels the pinned revision and can copy its full SHA-256; it
does not fall back to another slot. A stale or changed object leaves the
existing preview unchanged. This opens a static inspection snapshot and its
declared material channels. Surface marks, correction jobs and import back
into a card are separate, unported parts of the old Assets Workbench.

In the Materials pane, **View Base Color** and **View Tangent Normal**
open the exact embedded PNG/JPEG selected by the glTF material index and
channel. The viewer reports source dimensions, image digest, and the declared
UV set. Clicking the image opens the original decoded raster crop at integer
physical-pixel scales. A changed card, slot, object or superseded selection
cannot deliver pixels into another view.

**Mark texture** adds a local point note at an original image pixel. Each
note is scoped to its project, asset card, exact GLB SHA-256, material index,
channel and image binding. Notes follow the same bytes from Candidate to
Current once reopened, not a replacement GLB. Select a note to inspect its
original pixels or remove only that note. Backup/restore includes the note
index and referenced verified GLBs. **Paint area** and **Erase area** save
local freehand strokes on release, with a radius in original texels and a
separate preview overlay. Strokes and point notes can coexist without changing
the source color/normal images, UVs, or approvals. Changing the active GLB,
material, or channel does not import strokes from another map. The original
pixels crop is unmarked. **Export marked map** and **Export all marked maps**
create a local, original-resolution package from the saved brush draft and
the exact same live asset revision. It contains byte-exact PNG/JPEG originals,
PNG marked previews, binary PNG masks (white selects, black protects), and
a SHA-256 manifest with the material/image binding and source-pixel strokes.
Empty masks are omitted and an entirely empty package is refused. Up to 16
targets, 16 Mi texels per map, 32 Mi texels and 100 MiB per package. This is
not a repaired texture, no model is edited, and nothing is sent to Codex.

**Prepare texture request** adds a defect description and an offline
`request.md` to a verified all-maps package. The request names the exact
asset, live revision, annotation snapshot and relative hashed attachments.
**Copy prompt** reads that saved text only after checking those files and
the live source/draft again. No provider, session or agent is started.
Sending/applying correction requests and 3D surface painting remain separate
legacy gaps. Standalone BLEND notes are unchanged.

## Native editable asset working copy

From the exact approved **Current** asset in 3D Workbench, **Create Blender
working copy** writes a separate package outside the project. It includes a
byte-exact `source.glb`, a pinned `baseline.blend`, a separate initially
identical editable `working.blend`, a verification report and SHA-256 manifest.
Use `working.blend` for edits. This does not open a Blender window, change the
asset, approve anything, or submit a Candidate.

Blender 5.3 imports the closed source with automatic script execution disabled.
A separate Blender invocation verifies the reopened baseline against the
imported source: scene object and mesh names, positions, topology, normals,
UVs, face/material assignments, material node state and exact packed maps.
Source material image hashes and UV bindings are also compared against the
GLB; unsupported sources or a changed approval are refused. This slice
supports static core GLB only and does not restore correction submission,
editing operations, or their review/acceptance.

For a single embedded Base Color or Normal map, select that map and choose
**Audit saved texture edit**. The app reads fixed members of the local
working-copy folder, reconstructs the approved source in Blender, and audits
the saved `working.blend`, not the editable manifest alone. A passing result
requires changed decoded RGB pixels in the selected, unshared packed image;
the original alpha, encoding, dimensions, color space and protected meshes,
UVs, materials and bindings stay unchanged. **Copy audit report** verifies
the same scope and files again and copies JSON. Auditing itself is read-only.

After a successful audit, **Submit audited texture edit** is an explicit,
separate action. It copies only the verified image into an appended region
of a new GLB, keeping the previous binary bytes and all other JSON structure
and bindings unchanged. The new Candidate opens in Model Review with the
original Current still approved. Review and restore keep its texture
provenance. No Candidate is created if the package or approval changed,
the image is shared, or the Candidate slot is already occupied. This does
not auto-approve, import a general edited BLEND, or return geometry changes.

The explicit **Accept candidate** and **Keep current** decisions were checked
independently in the native Linux UI, including restart. Accept promotes the
exact edited GLB and moves the former Current to Previous; Keep Current
clears Candidate without changing the approved digest.

**Audit saved geometry edit** takes one exact Blender mesh object name and
the saved package folder. The app reimports the current source, checks both
BLEND files with auto-execution disabled, and reports the number of moved
vertices only if topology, protected mesh attributes, UVs, material bindings,
packed images, object transforms and all other meshes are preserved. Shared
meshes and non-static or external files are refused. This is a scope check,
not visual quality validation. A separate **Submit audited geometry edit**
rechecks the package and creates a Candidate only. It supports distinct dense
position accessors in the approved core GLB. The return maps Blender vertices
to original primitive identities (not nearest coordinates), appends the edited
position buffers without touching original BIN bytes, and verifies the exact
edited vertices by independently reopening the Candidate in Blender. It
keeps topology, original normal data, UVs and packed textures and refuses
shared/ambiguous positions. Accept or reject remains a separate decision.

## Native static asset FBX delivery

Once a single Props/Modular Current is approved and there is no Candidate,
**Export FBX + textures** makes a new package from that exact static GLB.
It includes binary FBX, a verification report and exact core GLB PNG/JPEG
maps with a separate PBR reference. Blender independently reopens the FBX
and checks per-part geometry, UV corners, winding, normals, face materials,
and the exact embedded base-color and normal-map bindings. Other core PBR
channels are available as sidecars; an exact reconstructed FBX shader graph
and Unity import are not claimed. Source/approval are unchanged; **Export
current GLB** still writes the byte-exact Current. This is not the legacy
multi-asset job export, animated Assets FBX, or combined BLEND scene export.

## Native named asset sets

**Assets → Sets** creates named drafts from existing cards independently of
import batches. Freeze requires each member's exact approved Current GLB
with no pending candidate. A frozen revision keeps ordered member names,
categories and digests, with a separate content-addressed copy per digest.
New card revisions, including versions beyond review's Previous slot, do
not replace frozen files. Each frozen part can be inspected in the 3D viewer.
Delivery is a fresh folder of verified GLBs and a SHA-256 manifest. The same
historical bytes are covered by native project backup/restore. Drafts are
editable without rewriting the revision history. No planned generation
actions or new MCP write endpoints are advertised.

## Native modular layout and static scene delivery

Open **Edit layout** on a frozen set revision. Each revision has its own
editable layout. Instances use the exact frozen GLB digest, including reuse of
one model at several positions. The editor saves translation in metres,
XYZ Euler angles (rotation matrix Y × X × Z), uniform positive scale and
optional grid/angle snapping. The X/Z pivot map and multi-mesh 3D preview
share the source glTF origin and right-handed +Y-up axes. The viewer composes
static GLB geometry without merging transforms back into source files.
Native backup/restore preserves layout metadata and the referenced set
revision files. **Export layout + GLBs** writes exact source GLBs and
`scene-layout.json`, with explicit relative paths, SHA-256 and column-major
matrices. **Export combined GLB** is separate and writes one self-contained
`scene.glb` plus `scene-verification.json`. It keeps instance roots and
transforms, reuses source meshes for repeated placements, and preserves
embedded source binary payloads rather than transcoding textures or
welding geometry. The reopened GLB is checked against the saved layout for
placement hierarchy/matrices, indices/winding, world positions, normals,
tangents, UV0, vertex colors, used PBR factors and embedded maps. It
supports static triangle meshes in the core glTF 2.0 profile with embedded
PNG/JPEG. Unsupported attachments such as animations, morphs, cameras or
extension-defined semantics fail closed; use the layout+sources export
instead. For an independent Blender 5.3 check, use
`desktop/tools/verify_layout_glb_blender.py` in a fresh background process
with autoexec disabled, passing the existing layout manifest, the combined
GLB and a new report path after `--`. The QA run compared a repeated prop
and a module with separate source imports under the same placements.
This is not a combined BLEND/FBX or an import test in Unity.
The layout work does not yet include mouse gizmos or material/geometry
production tools from Electron.

## Native read-only 3D Workbench

**3D Workbench → Open model** inspects an explicit source in a
background Blender 5.3 job. The original and Current/Candidate review slots
are never written. The Workbench hashes a disposable copy, checks closed
BLEND dependencies from file blocks before opening it, and clears driver
list references on the disposable decoded copy. Blender runs with factory
settings and autoexec off. This supports regular self-contained BLENDs saved
by Blender 5.0–5.3, uncompressed or Zstandard, with packed single-file
textures and approved local mesh modifiers. Linked libraries, unpacked
images, external text, media/cache/simulation blocks and unsupported modifier
stacks fail closed. This is a conservative input profile, not a general
sandbox for untrusted Blender binaries.

Only visible evaluated meshes in the active view layer are rendered as a
separate verified static rest-pose GLB. The native inspector inventories
source objects, materials, bones and actions, including a count when the
list is truncated. The initial inspection does not start playback; procedural Blender
shaders are not guaranteed to match a glTF preview. The local Workbench
fixture tests require Blender 5.3 and can be created with
`desktop/tools/fixture_workbench_blend.py`; they cover driver suppression
and rejecting unpacked or linked sources.

Binary FBX 7100–7700 supports a model with no maps or embedded PNG/JPEG
images. A bounded structural scan runs before the Blender FBX parser, and
arrays are decompressed to their exact declared size. FBX media paths are
labels only. The texture reader is replaced with one that imports only
verified embedded data through controlled paths in the disposable folder.
Missing or ambiguous sidecars, ASCII FBX, and other image formats fail
closed. The FBX inspector starts in a static rest pose, lists the source
rig and clip ranges, and does not promise authoring-tool shader parity.
For an eligible local FBX, **Actions → Play clip** opens the selected
skeletal animation through a temporary GLB. For files with several eligible
clips, select the row by name, frame range and displayed Stack ID. Up to
eight clips are supported under this strict profile: one layer per stack,
separate animation channels, one skinned rig and supported integer frame
timing. Only the selected clip is prepared, and duplicate labels do not
select a clip by name. Unsupported animation stays inspectable without
being playable; no clips are removed from the original file. Binary and embedded
media checks are unchanged. This is a read-only preview, not an export.
**Back to inspection** returns to the original rest pose. The original
FBX, review slots and ordinary BLEND and GLB playback are not changed.
FBX does not expose the BLEND-only **Sample frame** action.
Fixture generators: `desktop/tools/fixture_workbench_fbx.py` and
`desktop/tools/fixture_workbench_fbx_motion.py`.
The original single-clip rollout used Blender 5.3.1 to reopen a genuine
skinned clip and a generated preview;
independent pose and UV witnesses agreed at five sample times. Three
native checks on Linux covered Play/Pause, seek and return, changed-file
refusal, and existing BLEND/GLB behavior at 1040×650. The Linux suite
passed 277 tests (77 ignored); the actual packed BLEND map regression
also passed separately. The Project MCP definitions remain unchanged.
The multi-clip rollout re-opened both clips from the ordinary Stage 16 FBX
export and a separate equal-range two-clip file in Blender 5.3.1. Five
independent native checks covered distinct poses, exact selection and
return, late file replacement refusal, unsupported timing or clip count,
and the old playback paths. The final Linux suite passed 278 tests
(78 ignored); all 69 Project MCP definitions remain the same.
For packed BLEND, Actions → Sample frame redraws the mesh at an exact
integer frame. The sampled snapshot can step ±1 or return to rest pose.
Only a single armature and a verified active slot or exact dormant slot
identity are eligible; multi-slot clips, NLA and mixed-scene animation
are inventory only. All pose jobs verify the inspected SHA and retain the
previous preview on failure. The original, drivers and review revisions
are not modified. Driver-based corrective shapes are not evaluated.
Fixture generator: `desktop/tools/fixture_workbench_pose.py`.

For a packed BLEND, **Materials** distinguishes image names from direct,
verified Base Color and Tangent Normal bindings on visible preview faces.
It shows the packed map dimensions, color space and original-byte SHA-256,
and resolves sampling and tangent UVs separately for each used mesh.
It flags a mismatch, unsupported node graph, ambiguous UV or unused slot
without claiming that the binding caused a visual defect. No texture is
written or unpacked, and Stage 14 retains its independent replacement filter.

**Materials → View packed map** opens the selected direct Base Color or
Tangent Normal as a 2D image, including bindings with unresolved or
mismatched UVs. The separate job rechecks the inspected BLEND SHA-256,
closed preflight, exact material/channel/node and packed-byte SHA-256,
then decodes only PNG/JPEG within byte and pixel limits. The panel names the
source map, gives its original dimensions and color space, and marks a
downsampled 8-bit display. It does not evaluate UVs, shading or Blender
color management. A replaced same-name source requires reinspection.
Closing the panel or changing the context discards its pending result.
No original, Review slot, project file or external texture is written.

**Mark texture** adds a short note at a point on the fitted 2D image.
Blank margins cannot be marked. The point uses upper-left normalized image
coordinates, not mesh UVs; changing the window or sampling another pose
of the same source does not relocate it. Notes are project-local, bound to
the source, material/channel/node and packed map, and included in project
backups as vectors/text only. A changed source or conflicting edit is
rejected before write. Selecting a note highlights its position and allows
explicit removal. No mask, response job or texture modification is implied.

**Inspect pixels** on a selected saved note reopens the exact packed map
and decodes the original before cropping up to 128×128 pixels. The crop
shifts inward at the edges; the pane labels zero-based top-left origin and
note coordinates. It uses exact display-texel copies at 1×/2×/3× physical
pixels, without enlarging the downsampled thumbnail. Detail is decoded
8-bit color, not a reconstruction, an ICC transform or Blender shading.
The note and source are revalidated and stale results discarded.


If the exported pose references a UV set beyond the viewer's UV0 support,
the preview shows neutral geometry with an explicit notice while the inspector
still reports the source bindings. Exported review HTML also labels this case.
Fixture generator: `desktop/tools/fixture_workbench_material_maps.py`.

**Mark defect** adds a short note to the visible surface of the displayed
3D snapshot. The saved anchor records the exact source SHA, triangle
geometry digest, clip/frame (or rest), primitive, triangle, barycentric
coordinates, and resulting world position. It follows the surface across
camera views and is hidden when occluded or when viewing another pose.
Project-local marks reopen with the model and are included in backup.
Background clicks do not create marks and changing projects resets the
inspection context. Marks neither write the source nor alter review slots.
**Marks → Select for task → Attach to task…** hands selected saved marks
from this exact source and pose to Planner for explicit confirmation on
an existing active task. The task shows stable IDs, notes, clip/frame or
rest, and source/geometry hashes. Deleting a mark in Workbench leaves its
task note visible as stale; **Unlink mark** removes only the task link.
The board and mark book round-trip in project backups. The task does not
copy or reopen the original model and does not send anything to an agent.

**Marks → Export review** creates a local folder with separate Front,
Right side and Back PNGs, a standalone HTML index, and JSON. Numbered
callouts correspond to the saved notes; hidden surfaces are not marked
in a view. The manifest includes the exact source SHA, preview and
geometry digests, optional clip and frame, image checksums, and
surface/label coordinates for each visible mark. Only the displayed pose
is exported. The original source and unrelated notes are not copied.
The export validates its files before publishing and refuses stale
notes. It does not send anything to a third party.

With the matching source and pose open, use **Planner → Prepare task
packet… → Export task packet** to export only the live marks of one
selected task. The packet identifies the project, task ID, plan revision,
source, geometry, and pose; it contains the three marked PNGs, local HTML
and JSON checksums, but not the original model. It refuses to publish
if selected marks or the confirmed plan change during rendering. Generic
**Export review** still captures all marks for the current pose.

A separate **Open model → GLB** route plays a self-contained
animated GLB with one scene, one skin and up to 32 saved clips. The
**Saved GLB clips** buttons select by the opened file's clip ordinal,
not by a potentially duplicated title. STEP and LINEAR tracks support
translation, rotation, scale and bounded morph weights; morph deltas
are applied before skinning, with up to eight influences per vertex.
An unsupported clip does not replace the last working preview. Reviewing
a pose does not certify the scene for export or approve a revision.
Play/Pause, ±0.25 s, Reset and fixed camera views reuse the decoded
materials/textures. GLB motion does not reuse marks from the static
or sampled BLEND views. The exact two-revision comparison still uses
its separate, narrower single-clip profile. Controlled Blender fixture
and independent comparison scripts:
`desktop/tools/fixture_workbench_motion.py` and
`desktop/tools/verify_workbench_motion.py`.

For eligible packed BLENDs, **Actions → Play clip** verifies the exact
source SHA again and bakes the selected rig action once to a temporary
GLB. Playback begins at the selected action's first integer frame;
the source frame range and integer FPS are shown, and the reopened
GLB must match its expected duration and mesh/rig inventory. Limit:
one unambiguous armature, supported vertex groups and up to four
weights per vertex, no active NLA, constraints or additional active mesh
modifiers. Playback approximates Blender's Preserve Volume with linear
skinning and does not evaluate Blender drivers. **Back to inspection**
restores the original viewer entity and its marks. No source or review
files are written.

**Open model → OBJ** reads polygon meshes natively without Blender.
Supported inputs include positive/relative corner indices, positions,
per-corner UVs and authored normals, smoothing groups, and planar
faces up to 64 corners (including simple concave polygons). Groups
and declared material names appear in the inspector. The preview
keeps authored XYZ numbers, uses +Y up and +Z for the front view,
and assigns no physical units. `mtllib` entries are counted but
never opened and material names receive a neutral preview. Freeform
surfaces, file inclusion/commands, invalid faces and non-planar
polygons fail closed. OBJ marks and review packages use the exact
source hash and the same project-local validation.

No FBX real-time playback/frame sampling, Windows run, OBJ MTL
loading, legacy UV paint/masks, automated texture repair, or new
MCP tools are claimed.

### Representative heavy Asset intake

Native local MCP `asset_register` and `artifact_register_version` accept a
single checksum-bound inbox GLB up to 128 MiB. The native parser's decoded
geometry and texture budgets still apply. This does not expand simultaneous
two-model comparison or optional editing/Blender worker budgets. Original
bytes are retained, not downsampled on import.

## Earlier cutover checklist

This checklist records the original acceptance plan. For the latest results
and open gates, see [Remaining acceptance and functional parity](#remaining-acceptance-and-functional-parity).

Use end-to-end workflows, not the number of MCP tool names. A native helper
is not parity unless a user can start or continue the workflow in the app,
inspect the result, and recover it without recreating unrelated work.

| Workflow | Existing native evidence | Still to verify or fill |
| --- | --- | --- |
| Character: source → approved package | Saved sixteen-stage route and stage-specific custody; approved GLB/BLEND package, independent Blender audits and recovery of an exact previous issue | Complete clean-run and interrupted-run acceptance on representative new models, formats, editable hierarchy, weight and animation behavior in Unity. Do not equate fixture structural audits with visual rig acceptance. |
| Asset: import → review → delivery | Scoped manual intake, Current/Candidate, texture and local mesh correction paths, Geometry Modules, Shared Props, Composite, Foliage, saved masters, exact accepted scene exports | Repeat formerly supported special cases with real assets, including version/repair/playback and recovery across cold starts. Classify actual missing operations individually; partial MCP alternatives are not blanket parity. |
| Planner and Unity Report | Saved plans/tasks and exact links, report drafts, staged evidence and controlled reports, explicit approval gates | A complete Unity-side edit → capture/report → planner follow-up in a clean test project. No assertion Unity ran from Rust based on a synthetic report fixture. |
| Codex and agent-assisted work | Separate Review and Production chat, stock Linux adapter for the exact saved thread, offline continuation and exact Source/Color/Depth and selected texture-group context fixtures | Verify an authenticated stock round trip. Port and verify remaining stage-specific actions and result handoffs. Never adopt a thread by name or search the user's private history. |
| Windows desktop | At the time of this checklist, native GPUI and file dialogs had been exercised on Linux | Windows installation and limited runtime checks are now recorded below. Authenticated production Codex and live in-app update are separate gates. |
| Existing project data | Native portable backup and restore of verified data | Automatic conversion of old Electron project stores is not required for the Rust functional port. Keep both stores intact. This exclusion does not waive proof that users can reopen, back up, restore, and continue native projects. |

After this checklist, the browser-style redesign proceeded before the live
acceptance gates. The redesigned shell and main RU/EN flows were exercised
in the native app; that does not establish complete Electron replacement.

### Codex review history

The native review panel reopens the last 32 sent notes, visible responses
(32 KiB max each), and outcome labels in the original project, character or
asset card. Errors retain a plain outcome, not raw server diagnostics. Drafts,
account data, thread IDs, tool logs and internal prompts are not written.
History is local plain text, outside MCP and portable project backups. It is
bound to the project location and card; moving/copying it is not supported.
Reopening or reloading never starts a turn, replays a request, or resumes a
server thread. A successful *new* job still stages a Candidate for manual review.
A stale save, wrong scope, damaged record, or conflicting writer is refused.

The offline protocol fixture supports **Continue test** after a reply-only
turn. An explicit follow-up calls `thread/resume` on the same app-owned local
test server and verifies its thread ID and job folder before starting a turn.
The original project/card, Current revision, immutable model copy and empty
Candidate slot are checked again. Failure does not start a fresh thread.
The last reply-only job also saves a per-review test binding, excluded from
portable project backups. After desktop restart, **Check saved test thread**
uses a fresh isolated fixture process to check the stored account/profile
(there are no credentials), thread ID, canonical job directory, Current
digest and immutable model copy. It exercises `thread/read` and
`thread/resume` without `turn/start` or model output. Reopening does not
send a note or start a process. After a successful check, **Continue test**
explicitly sends a new note to the verified offline thread. It reopens and
rechecks the same binding and revision, never falls back to a fresh thread,
and allocates a fresh test turn ID. Only a returned, exact fixture may become
a Candidate; accepting it remains separate. Signed-in continuation is not
enabled.

### Live native UI context (read-only)

A normal **Copy Project MCP config** still gives access only to the scoped
project tools and does not connect to a window. On **Projects**, choose
**Copy temporary live-UI config** only when you want a local agent to read
this exact open window. Treat the temporary config as private; do not
commit it to the project. Its window access expires after 30 minutes and
ends when you close, disconnect, switch projects, or replace it with a
new temporary config. No agent or provider starts when you copy it.

The `ui_get_context` call takes the exact `projectId`. It waits for a new
paint acknowledgement from the same authorized window. It reports the
visible screen, exact selected owner where meaningful, and the visible
production step separately from the last loaded saved workflow revision.
It does not load a closed window, use a last-screen file, or guess from a
saved Current model. A settled supported Character Review frame reports
its exact revision SHA, slot, dimensions and camera angles; unverified or
transitioning viewers leave that object unset. The context does not read
PNG pixels, save/capture, navigate, adopt a candidate, move a stage,
launch Codex, call Unity or grant an MCP client any additional project
write authority. Use the existing explicit read-only viewer APIs for
durable asset metadata.

For camera control, choose **Copy temporary camera-control config**
separately. A read-only live-UI config cannot control the camera.
Read `ui_get_context` and pass the exact `viewer.cameraTarget`, a
`commandId` UUID and one of `front`, `right`, `left`, `back`, `top` to
`viewer_set_view`. Control is limited to the currently presented Character
Model Review Material viewport. An old frame or changed model does not
authorize a new command. Acknowledgment includes the currently painted
target, not just a queued UI change. Orbit, zoom, navigation, capture,
asset updates and approvals are not granted by this feature.

For top-level navigation, choose **Copy temporary screen-navigation
config**. It is separate from the read-only UI and camera-control
configs. Read the current `ui_get_context` result and pass its
`navigationTarget`, an explicit `commandId` and one destination screen
to `ui_navigate`. The app confirms the requested screen only after it
is painted in that same window. A stale proof, an open edit, a pending
dialog or an unsupported sub-screen refuses instead of discarding work.
Current project, model revision, approved state and saved workflow
stage are unchanged. This first navigation slice opens only the
top-level Dashboard, Projects, Characters, Assets, Gallery, Notebook,
Planner, Unity Activity and Settings. Role-specific artifact and
workbench routing are still separate.

For the already selected Character, `ui_navigate` also accepts an
optional `productionTarget` from the plain Characters roster. Use
`screen:"characters"` plus the exact Character ID, saved workflow
revision and current or earlier step key. The entry is paint-checked;
the receipt distinguishes the visible step from the saved step.
Inspecting Source after advancing to Views does not rewind the saved
workflow. A different Character, unknown or future step, stale revision,
wrong origin or session without navigation permission is refused.
This does not open arbitrary artifacts, alter a model, start Codex, or
expand camera or capture privileges.

From the plain **Assets** screen, the same temporary navigation config
can open an exact saved Asset Studio job using `assetTarget`: active job
ID, workflow revision and the already saved Source, Composition or Images
stage. This inspects the existing job: it verifies the particular saved
stage and acknowledges the native paint without selecting a job by title,
changing the draft, approving anything, or opening files from arbitrary
paths. Geometry/Assembly readiness and exact role/artifact navigation
remain separate.

If no live connection or paint arrives, report that rather than claiming
the user saw a given card. The remaining viewer commands are not
advertised.

### Character Production chat: implementation and acceptance

See the [current Production chat instructions](README.md#character-production-chat)
for the stock adapter. It checks private workspace routing, tries only
the saved concrete thread ID and never sends a turn from an open or a
check. An unloaded thread is eligible to resume, but only the exact idle
read-only response allows explicit send. Tests distinguish a different
sibling ID in the same session tree, provider mismatch, and an unsafe
sandbox from successful continued work. A stock signed-in round trip,
Windows runtime and the guided context/result handoff are separate and
not certified by these tests.

#### Historical fixture-only baseline

The following records the state before the stock adapter was connected.

The **Production chat** line in a saved character's **Production route**
is separate from disposable **Codex review**. Opening or switching a card
reads only local header metadata. It does not start a process, create or
resume a thread, or load a conversation. The normal build shows **No
saved session** or **Saved · not checked** when the private header can
be read. Real production session access is disabled: no verified
start/open action is offered, even if the local CLI is installed or
signed in. The existing manual prompts remain available.

The private binding belongs to the exact project and card, not its name,
and stays outside project backups. It does not store credentials, email
or transcript. The metadata path checks the owned work and isolated
profile folders, executable/version, exact non-ephemeral thread ID, and
account fingerprint. It independently rechecks the live character,
ordered source digests and production revision before publishing a
result. Sources are bounded to 32 MiB per reference and 256 MiB total.
It does not require a saved Current GLB, edit character data or advance
production.

The strict transport is injectable only in the compiled tests.
For an explicit test creation it starts an empty non-ephemeral thread
and checks the same identity in a fresh process before saving the
header. The check asks for one exact unarchived indexed record by
thread ID, account and working folder, then reads that same thread
without turns. **Verified idle** requires idle in both responses;
`notLoaded` is only **Identity verified · idle unconfirmed**. A running
or mismatched thread is refused, and there is no fallback. This route
does not use `thread/resume`, send a turn, sign in, import a Codex
profile, or return a model. The separate one-shot Review route is
unchanged.

The installed stock Codex CLI 0.172.0-alpha.2 emitted the schema for
these metadata methods. A separate signed-out stock probe in a clean
profile returned no account or user ID and refused a fabricated
thread ID. It did not list, start or resume a thread. Neither check
establishes real account/workspace identity, empty-thread persistence
or signed-in continuation. Those remain parity gates, not completed
features.

Seven independent Linux GPUI checks verified that the normal build
showed manual prompts rather than session controls. With only the
compiled-test transport, two separate app processes reopened the same
private header and exact thread ID on a character with no Current
GLB. The strict fixture used 33 isolated processes and exercised 21
metadata refusals; a cold ephemeral thread was not adopted, and
`notLoaded` was not shown as idle. Late card, route and source changes
did not install an old result. A new project restored from backup did
not inherit the header. No login, turn or real account session was used.
The full native test run reported 235 passed, 0 failed and 71 ignored.

The separate offline send regression exercises one explicit read-only note
after a cold check of the same fixture thread. It accepts text only from
that exact thread and turn. An unconfirmed idle state, a foreign workspace
reported during resume, or a source route change after checking all prevent
dispatch. The fixture does not write the production project or private
binding. This is test coverage for eventual persistent chat, not a live
session or a newly enabled stock control.

The test build also offers an explicit composer only with the injected offline
fixture. It checks the exact idle binding again before dispatch, leaves the draft
intact after failed or ambiguous delivery, and does not send on Enter, reopening
the route, or checking the binding. Normal production builds do not expose the
fixture controls; manual prompts still work without a verified real session.

## MCP inventory

The Electron registry declares 124 names. The compiled native project
endpoint following the approved FBX/OBJ confirmation change advertises
127 descriptors: 103 share a name with Electron and 24 are native-only.
These include the two native Review queries but exclude the separate
Review endpoint. A shared name does not guarantee compatible parameters
or equivalent workflows. A differently named native replacement may
cover a legacy workflow without preserving its old payload. Use the
end-to-end release gates above, not the registry counts, for parity.

For native manual mesh intake, read `guided_workflow_get` for current
`revision`, `meshCandidateHistory` slots and the source digest list.
`guided_candidates_list` takes these exact values and returns only the named
slot's current-lineage candidates without original filenames or disk paths.
`guided_candidate_restore` takes the returned native candidate ID, its hash,
and an idempotency key and verifies the mesh and original package before
adding a pending version. It does not approve or advance production.
Repeating the exact request replays only the immediate unchanged result;
changed lineage and conflicting key reuse are refused. Electron UUIDs,
invalidated upstream branches, image/depth histories and Model Review
Archive are not part of this native contract.

For native manual color-view prompts, `guided_manual_image_prompts_context`
checks the exact stored original artwork and the current pending, same-part
color anchor when available. It returns SHA-256, format, role, target slot,
lineage hash and saved plain text, never image bytes or local paths.
`guided_manual_image_prompts_save` writes valid fresh outputs together, with
per-slot duplicate, stale and invalid statuses. It preserves saved text for
the same lineage and keeps up to four prompt lineages per view slot. Changed
conditioning requires a new context; saving prompts does not fill the image
slot, approve a candidate, send the text or run a provider. The same tools
accept `purpose: "depth"` on the context read, and a `depth-…` slot ID on
save. Depth prompt metadata lists only the exact pending paired color
candidate and the SHA-256-verified bundled AetherFlow style PNG. Missing or
unverified pairs stay blocked, with no alternate-color or shared-sheet
fallback. Replacing the pair invalidates the old prompt for that slot without
deleting it. The tools do not expose image bytes or local reference paths,
generate a depth map, use legacy request IDs, or support texture projection.

**Attach one saved Gallery image to a character.** At the current **Source
artwork** stage, read `sourceAttachment.commonArguments` from
`guided_workflow_get` for the exact existing character. Read the active
concept ID, revision and image SHA-256 from `reference_list`, then send
the combined arguments to `guided_source_add`. The current workflow
revision and ordered source SHA-256 list are both required. The exact
Gallery image must be unlinked or owned by that card. A repeat with the
current roster and an already present image makes no changes. Stale
requests, archived concepts and damaged sources are refused. This does
not select a card, change stages, approve, or generate anything. Legacy
artifact IDs and file paths are not accepted.

On an already open **Source artwork** page, use **Refresh source
references** to see a newly attached image without restarting. Refresh
does not advance or approve anything. If the exact source list changed,
the previous saved plan remains readable as **Earlier**. A dirty draft
is preserved but cannot be saved against different references. With or
without a plan, **Continue** refuses a source list that changed on disk
until the on-screen list has been refreshed.
Linux verification: 304 passed, 78 ignored. An additional GPUI run at
1040×650 checked stale Continue, explicit Refresh, exact artwork pixels,
preserved draft text and a cold portable reopen. A separate local MCP
process showed all 71 earlier tool descriptions and schemas unchanged.
Windows and live accounts were not tested.

In **Source artwork**, **Use a reference plan** is optional and off for
existing projects. Open **Artwork** to inspect the checked original, then
use **Write or edit plan** to fill the nine Markdown sections. Label
inferred details separately from visible evidence. **Save new version**
records the plan for the exact card and ordered source artwork. It does
not advance production: use **Continue** separately. Saved versions stay
readable even when earlier or disabled. If sources change during an edit,
the draft remains visible but cannot be saved for the new sources. Cancel
the edit and open a fresh plan, or **Turn plan off** to continue without
guidance and keep the history.

With planning on, a fresh Color prompt context includes the verified
current plan once as quoted guidance. It is not appended to existing
saved prompt text or clipboard output. A plan with missing, damaged or
different inputs cannot guide Color. With planning off, the original
Color prompt context remains unchanged. This does not change Depth or
Texture prompt rules, launch Codex, or generate artwork. Four independent
GPUI checks covered exact original previews, rejected invalid edits, Save
before Continue, earlier plans after a Source change, and portable
reopen. The existing 69 callable tool definitions were unchanged.
The final Linux suite passed 270 tests (76 ignored). The earlier
16-stage character workflow completed again with Blender 5.3.1 while the
optional plan was off. This is not a live Codex or Windows test.

In the active native **Color and depth views** stage, saved **color and depth** prompts
are shown only on their exact rows. **Refresh saved prompts** reloads externally
saved prompts. **Copy prompt** verifies the displayed text, slot, active project,
revision and references again before writing plain text to the clipboard.
Depth copy rechecks the exact matching color candidate and bundled style PNG.
Stale prompts cannot be copied. **Edit prompt** works on eligible slots even
before any MCP prompt exists. It checks the current reference lineage again on
save and keeps the last three text edits per lineage. Unsaved text is not
copied by the row's **Copy prompt** action. MCP batches still cannot overwrite
saved text. On an eligible exact depth row, **Open reference folder** and the
two **Copy … file path** actions make a verified local copy of the current
matching color image and the bundled depth style. The project-local pair
is published together, never overwritten, and does not start a provider.
On color rows, **Reference files** lists verified original artwork and at most
one current alternate color anchor for the same part, never the target slot.
Each **Copy file path** and **Open reference folder** rechecks this exact set
before handing over the local files.

For head Color, **Simplified hair** asks for thicker connected locks with
small gaps closed while keeping the silhouette, face, length, palette and
ornaments. **Match reference** keeps the original shape and major locks.
The setting applies only to fresh head Color prompt context. It does not
rewrite a saved prompt, alter an image or model, or change the saved
reference plan. If a saved head prompt belongs to earlier settings,
reopen Edit to update it before copying. Depth still follows its exact
paired Color; Body and Texture prompts are unaffected. Existing projects
retain their previous prompt behavior until a choice is made explicitly.
The final Linux suite passed 272 tests (76 ignored). The synthetic
16-stage character route also completed with Blender 5.3.1 with no hair
mode selected. Five independent GPUI checks confirmed mode-specific head
prompt history, unchanged texture and Depth context, 16 byte-identical
handoff files, and portable reopen. All 69 callable MCP definitions are
unchanged. This does not test image generation or a live account.

For one current head or body Color image, **Prepare correction** opens a
local request. Choose **Edit current candidate** to describe a specific
defect or **Fresh reference** to ask for a clean replacement. Both use
verified original references, with at most one other Color view of the
same part. **Preview request** shows the exact selected image for
comparison only; it is never attached as a candidate input. A current
reference plan is quoted separately, and the head hairstyle choice applies
only to a head Color request. **Copy correction request** rechecks the
selection and files before copying text. It does not create files, send
anything, replace a view, approve it, or advance production. Importing a
replacement remains separate. Longer text in the ordinary Character
prompt editor wraps to the viewport without adding hard line breaks.
Four independent Linux GPUI scenarios exercised both intents, exact copied
text, checks after tampering or leaving the selected scope, cold restore,
and the 1040×650 editor. All 69 Project MCP definitions and ordinary Color
and Depth responses stayed unchanged. The final Linux suite passed 276
tests (76 ignored), and the synthetic Blender 5.3.1 route ran all 16 stages.

On an active color row with earlier candidates, **Versions** lists only that
slot's current-lineage history. **View candidate** decodes verified stored
bytes for the preview. **Restore as pending** appends a new version pointing
to those same immutable bytes; it does not advance the stage or touch other
slots. Stale revisions, changed source or candidate bytes, and upstream-cut
versions are refused. This does not add image history to the MCP API.

Newly imported Depth records the exact managed Color version and digest
for the same part and face. This records which inputs were paired at
registration, not what the generator used: still review the shape and
orientation. Replacing Color can make only its matching map stale. Old
maps remain inspectable with their recorded Color when its file is intact.
In both image stages, row actions reflow at narrow widths; the paired
preview keeps both images fully contained without stretching or clipping.
Restoring an old Depth as current requires that exact Color version to be
current and intact. For a different Color, go back to Views and explicitly
import the matching map. Re-importing the same bytes under a different
parent creates a new revision; file identity is not inferred from pixels.

Older projects with unbound images stay readable. Opening them does not
change their progress, image history or saved exports. Fresh review,
approval, and mesh handoff must verify current exact pairs. Handoff
inspection reports byte integrity and pairing separately; a readable old
grayscale map alone does not make the 16-input folder ready. Neither this
check nor native import adds the legacy Electron opacity or black-border
rules to the native bounded non-flat grayscale check.
Five independent GPUI scenarios at 1040×650 verified the native paired
preview, exact re-import, actual 16-file handoff, blocked mismatches, and
both portable and older unbound history. The short Assembly confirmation
message still names the copied instance and shows both next actions.
The paired Linux suite passed 266 tests (76 ignored). The synthetic
16-stage character route also completed with Blender 5.3.1,
including texture restoration, weights and checked final export. This does
not exercise a live Tripo account or Unity import.

**Versions** on an active texture reference row lists only older image
candidates for the selected group and face after the current partition's
history boundary. Opening the list, viewing an image, and restoring it
verify the current project, revision, partition, group geometry, guides and
source images. Repartitioning does not restore candidates from the old group
at a reused index. Restore puts the exact managed bytes back for review
without approving or advancing the stage. No MCP command was added.

On a current Front/Back candidate, **Return for changes** marks only that
version as rejected. It stays in **Versions**, but the required slot is
empty for package approval until the user imports a replacement or restores
an image for review. No automatic fallback or stage advance. The action
requires free revision capacity so it cannot leave the slot unrecoverable.

**Accept image** records the exact pending image for the current group and
face. Package creation requires every active Front/Back reference to be
accepted and checks the managed files again. A replacement or restore
starts pending on that row only. Returning explicitly to this stage or an
earlier stage clears approvals for the next package; ordinary app restarts
retain them. Previously completed native routes still open without invented
per-image approvals.

**Prepare group package** makes the selected group's local handoff once
its Front and Back images are accepted, even when other groups are pending.
It copies the already verified native FBX and both exact paint references,
preserving their actual file extensions. The visible folder, like the
legacy delivery folder, contains only those three files; the native path
is keyed by project/card, partition, group, and exact source versions and
hashes. **Open package folder** rechecks the sources and copies before
opening. Unchanged packages can be reopened after a restart. A changed
approved pair gets a different folder, never an overwrite. This does not
port the legacy internal ZIP/artifact registry or advance the route; the
existing all-group handoff remains separate.

**Prepare one texture group over project MCP.** At **Prepare texture
references** (Stage 9), read `textureHandoffInspection` in
`guided_workflow_get(id)`. Use its `commonArguments` (project, character,
revision and partition SHA-256) plus an exact `group` from `groupKeys` with
`guided_handoff_prepare`. It uses the same local writer as **Prepare group
package**. The selected group needs its saved FBX and both accepted paint
references; other groups need not be ready.

The verified result reports `localPackage.directory` relative to the project
and each file's role, name, hash, size and format. Repeating with unchanged
inputs verifies and reuses the same package without replacing its files.
`guided_handoff_inspect` only checks inputs and the existing package; it
does not create a folder. This writes only a derived local package, not
workflow or review changes. Backups retain the inputs and approvals, not
the package folder. It does not launch Blender, send anything to Tripo,
make a ZIP, advance the stage, or verify any external delivery.

**Save group package copy…** is a separate native action for the currently
selected, already verified Stage 9 group. Choose one ordinary existing
folder outside the project and its backups. The app copies the exact group
FBX and the two accepted paint images without converting their format.
The new child folder also contains `handoff.json` with the group and workflow
identity, each file's role, size and SHA-256, and no absolute paths.
Canceling or losing the selected group's scope publishes nothing. A changed
source, changed destination or existing child does not overwrite any files.
The managed package and decisions stay intact; the stage does not advance.
When display names collide, the group selector and export row also show
the exact group key, so identically named entries remain distinguishable.
This does not launch Blender, open the destination or implement the legacy
MCP export command or ZIP registry.
Linux verification: 298 passed, 78 ignored; three independent native GPUI
scenarios at 1040×650, plus a separate Blender 5.3.1 fixture. The copied
FBX reopened with the selected group's geometry, UV and material. Both
paint files matched their accepted originals byte for byte. Native tests
drive the application through the directory picker boundary; the system
picker and Windows were not tested.

At **Prepare texture references**, the same native prompt tools accept
`purpose: "texture-reference"` and the exact `groupId` for context, then
that group ID and exact front/back slot lineage on save. The recipe pins the
current partition manifest and group FBX checksums, the two verified mesh
projection PNGs, original artwork, and reviewed color views for that group's
part. Changing the partition, its geometry, or a reference cannot expose
previous text as current. MCP returns hashes/roles, not paths or file bytes.
The native group tabs show saved prompts only for the selected group's exact
front/back rows. **Edit prompt** starts a blank draft or edits the current
saved text; **Copy prompt** revalidates the current files before writing the
clipboard. Save or cancel a draft before switching groups, navigating,
refreshing, or importing. **Reference files** on the exact front/back row
lists the original art, both projection PNGs for the selected group, and
the four accepted color views for its source part, in that order. FBX and
partition manifests are verified for lineage but are not attachments.
**Copy file path** and **Open reference folder** recheck the pinned set;
changed inputs or altered local copies cannot release a stale path. Local
copies never overwrite an existing folder. No provider is started.

| Electron tool | Rust status |
|---|---|
| `project_get_context` | Native endpoint (see scope below) |
| `project_get_status` | Native endpoint (see scope below) |
| `asset_list` | Native endpoint (see scope below) |
| `asset_get` | Native endpoint (see scope below) |
| `asset_register` | Partial: register one byte-pinned GLB, static binary FBX, loose OBJ or glTF with exact digest-bound sidecars, or guarded single-model ZIP from the project model inbox as an unapproved Prop or Modular baseline. Replay verifies the saved model and original dependencies; the glTF JSON, referenced buffers and images are retained in portable backup alongside the derived GLB. Active selection is not changed. |
| `reference_import` | Exact new Gallery concept from one project-inbox image: checksum and idempotency key pin original and preview. Current native `gallery_import` adds to existing concepts. No outside path, batch creation or implicit Character. |
| `reference_list` | Native endpoint (see scope below) |
| `reference_update` | Native endpoint (see scope below) |
| `plan_create` | Native endpoint (see scope below) |
| `plan_list` | Native endpoint (see scope below) |
| `plan_update` | Native plan name/description or revision-guarded progress of one existing milestone; no full-list replacement |
| `task_create` | Native endpoint (see scope below) |
| `task_list` | Native endpoint (see scope below) |
| `task_update` | Native endpoint (see scope below) |
| `task_link` | Native endpoint (see scope below) |
| `task_update_progress` | Native endpoint (see scope below) |
| `artifact_register_version` | Partial: one exact standalone GLB, static binary FBX, or loose OBJ/glTF with exact sidecars, or a single-model ZIP from the project inbox into a saved Asset Candidate with verified Current as parent. FBX, OBJ, glTF and ZIP retain exact required originals or archive members and the separate GLB in portable backup. Repeat verifies retained originals and model without rerunning Blender. No approval or selection change. |
| `artifact_list_versions` / `artifact_get_manifest` | Partial native Asset Review support. List only retained relatives linked by registered manual import receipts, not adjacent slots or same-name assets. Compacted ancestors are marked incomplete, not fabricated. The exact selected GLB manifest verifies bytes; dependencies describe saved relationships only. On an exact native Asset version with a managed FBX, OBJ or ZIP origin, `verifyOriginalSource` explicitly verifies the retained source hashes and sizes; it does not read unrelated links. Explicit character-stage mode reads one indexed Character input slot, pinned to the route and ordered sources; generated package artifacts outside slot history and legacy generic IDs are separate. |
| `blender_assembly_transform` | Partial: stage an independently parseable Candidate for one native static Asset and its exact named GLB leaf nodes contributing triangles to the active scene, with unchanged binary payload and protected Current. Explicit local glTF translation, XYZ Euler rotation and positive scale only. Matrix nodes, children, rigged/animated assets, arbitrary Blender files and automatic approval are not supported. |
| `operation_begin` | Partial: exact native Character Texture Workbench only; creates or reuses the real protected source checkpoint and separate editable BLEND. No Blender, acceptance, or advance. |
| `operation_finish` | Partial: audits the existing exact approved-source Character Texture edit and stages only Pending review. Does not accept generic success reports, modify Current or advance. Other legacy operation modes are separate. |
| `blender_export` | Partial: open the native user-confirmed FBX or OBJ export for an exact approved Character revision. No caller destination or automatic publication. GLB and editable BLEND remain the existing `export_create` package. |
| `blender_job_list` / `blender_job_events` | Partial native runtime receipts for manually confirmed Character FBX/OBJ exports. Process start is recorded only after a real generation spawn. Reported success requires the final manifest of that exact version; no paths, PID or raw logs are exposed. A spawn without a terminal receipt does not establish liveness. Job history is local to the installation/project location and is not imported from backups. The exact native delivery panel can request cancellation before package publication. A cancelled outcome is recorded only after the app-owned worker stops; the original files stay unchanged. Other Blender operations are not included. |
| `blender_job_cancel` | Partial: the exact opted-in live native Character export window can show a cancellation confirmation for its real FBX/OBJ worker. A request neither asks the process to stop nor claims an outcome, and cannot use a historical job or caller PID/path. The user clicks Cancel export; the read-only job event reports the verified terminal state. |
| `blender_weight_repair` | Partial: exact active Character Weight cleanup with approved texture BLEND. Pins named mesh, topology and selected normalized rows; explicitly allowed existing groups only. Pending independently reopened candidate. No paths, bulk cross-character edits, approval or visual deformation proof. |
| `blender_weight_transfer` | Partial: exact approved texture master and distinct retained native returned-rig donor at active Character Weight cleanup. Selected meshes, topology, vertices/regions, groups and distance must be explicit. Independent reopen audit and Pending rest preview only. No caller paths, approval, or deformation acceptance. |
| `blender_uv_surface` | Scoped Stage 14 mask, capture and restore modes. Restore produces a separately audited BLEND candidate with matching topology; no automatic adoption. |
| `blender_assembly_join` | Partial: join the complete named set of static Assets meshes from an approved Current. Blender 5.3 reopens both editable BLEND and GLB. Exact face lineage, per-corner geometry/UV/normals/materials and used texture bindings are independently checked. A separate manual Candidate plus BLEND/proof are kept in native backup. Rigged Character inspection is separately scoped below. |
| `guided_rigged_join_prepare` | Partial native Character rig preparation before Weight cleanup. One exact approved Texture BLEND, whole authored mesh-name set, all positive weights, preserved texture bindings and original action/rest state, independently reopened editable BLEND and GLB preview. Retained in native backup. Inspection only: no source/weight-master replacement, approval, stage advance or support for arbitrary rigs. |
| `checkpoint_create` | Partial: keep a bounded exact native Review Current or Previous GLB checkpoint. Its source bytes stay in portable backups even if ordinary history compacts. No changes to active selection or approvals. |
| `checkpoint_list` | Read native checkpoints from one exact managed card, without source paths. |
| `checkpoint_restore` | Partial: verify one exact retained GLB and stage it only as Candidate when Current matches and no other candidate is pending. Never attach a stale audit or approve. No whole-project rollback. |
| `export_create` | Partial: prepares the exact currently approved Character final GLB package for a user-selected destination in the native UI. Requires temporary navigation and exact current revision and digest. Does not report a copy or register a receipt before explicit native confirmation. Other legacy artifact export roles are separate. |
| `export_recreate` | Partial: opens the exact retained Character final-bundle receipt for recovery in the live native UI. Read receipt IDs with guided_workflow_get includeFinalDeliveries. A human still chooses the folder and confirms actual copying; no caller path, no Blender, and no rebuild of a later version. |
| `viewer_inspect` | Native saved card GLB inspection; not legacy live viewer state or command results |
| `viewer_set_view` | Separate temporary opt-in; strict current Character Model Review paint proof, literal orthographic presets, checked acknowledgment. No capture, navigation, or model changes. |
| `viewer_select_part` | Partial: selects an exact visible mesh node in the active single-version Model Review with temporary navigation opt-in. Paint confirms the selected row or indicator; no visibility, material or model changes. No by-name, comparison or non-mesh node fallback. |
| `viewer_play_animation` | Partial: explicitly opted-in, already open managed Asset Current/Candidate comparison only. Exact shared clip and speed in 0.25–2.0×. Confirms a later painted paired sample, never file changes. |
| `viewer_pause_animation` | Partial: pauses the same opted-in comparison on its last truly painted paired sample, not a queued frame. |
| `viewer_seek_animation` | Partial: exact absolute time in seconds (millisecond precision) in the same verified live comparison. Out-of-range positions are refused, not clamped. |
| `viewer_rest_pose` | Partial: confirms the authored rest of both visible managed versions, distinct from time zero. Character and arbitrary local Workbench sources are not covered by these live playback tools. |
| `viewer_capture` | Consent-gated native alternative: arm an already visible Character viewport and accept one exact `viewer_capture_request`; retrieve the committed PNG through `viewer_capture_read`. No unattended capture or legacy command IDs. |
| `unity_report_create` | Native draft with scoped Planner links (not a recorded report) |
| `unity_report_attach` | Native revision-guarded draft slots; staged PNG/MP4 basenames only |
| `unity_report_publish` | Native endpoint (see scope below) |
| `unity_report_replace_evidence` | Native endpoint (see scope below) |
| `unity_report_list` | Native title/summary search before pagination; no media or arbitrary field search |
| `asset_job_return_map` | Read-only exact owner and blockers for one registered native Geometry module or one to four exact shared-prop material assignments. Only Geometry takes the photo operation ID. Material reports an exact existing candidate on replay or blocks a different occupied return. No fallback mapping, Blender, or submission. |
| `asset_job_return_submit` | Geometry takes one exact assignment and the module photo operation ID. Material takes one to four distinct exact shared-prop assignments, with verified Blender previews and warning evidence before one saved revision. Pending only. |
| `asset_job_validate` | Native manual Prop integrity or exact Asset Studio Assembly readiness, per-master blockers, separate Pending / Accepted scene checks and export eligibility; read-only. |
| `asset_job_export` | Native local folder for current Composite or Prop Set; every retained master gets FBX and optional GLB. Foliage also gets its exact loose atlas and a bundle README. Only Composite copies the current human-accepted scene. No approval, Unity launch, or folder open. |
| `asset_job_components_list` | Partial: read bounded metadata or one component's face page from an exact verified inventory for a current Accepted shared source. No Blender or writes. |
| `asset_job_surface_run` | Partial: `inventory`, `inspect` or explicit `partition` on one exact human-accepted whole-sheet source. `assemble` builds one local Composite scene from exact accepted masters and placements; `foliage` builds one exact Geometry item's paired local atlas and cards from four accepted originals. The `sheet` mode prepares one native 2048 PNG and map from every exact accepted shared-prop Front in Images. The `crop` mode copies one proper rectangle of the current accepted Color original to a separate Pending PNG for the same item. Omit `sourceRole` for the same role or explicitly pin another accepted Color role of that item with its exact candidate ID and hash. Use `sourceKind: "job-original"` and the job's digest-valued `sourceArtifactId` to explicitly use the job original, without a source role. `normalize` prepares one atomic Pending batch of exact current accepted Color roles on a common transparent canvas, preserving the original files and approval pointers. `guide` on Geometry renders one exact independently approved shared source, or one current independently approved Module or separated Shared Prop GLB, to a 512 × 512 orthographic PNG. For an individual item, specify its item ID, accepted Geometry candidate ID and exact digest instead of the shared source ID. Repeat verifies and reuses the scoped receipt and output. No mode approves results or advances the stage. Geometry can now open a checked native guide preview and record an explicit human decision. This adds native review, not legacy `guide:front` slot IDs, automatic review, or downstream dependencies. |
| `asset_job_handoff_prepare` | Partial: `kind: "texture"` prepares a local per-shared-prop package of the exact human-approved one-mesh FBX and original color Front/optional Side, with checked relative paths, hashes and waiting items. No Blender, upload, material return or stage change. Geometry (`kind:"geometry"`) writes a sealed `handoff.json` in a new managed native photo operation for complete exact Geometry inputs. The manifest and physical package are verified together; an intact registered package is never overwritten. A wholly missing latest eligible package can be recreated from the same current sources. No approval, provider, stage change or legacy registry import. [Module fixture and 391 offline tests, signed-out Windows](https://github.com/shiza2xx/AetherFlow/actions/runs/50572404939). The exact retained operation can be reread through `asset_job_photos_read.receipt.geometryHandoff`, including historical entries. Shared-prop fixtures verify one physical sheet and map indexed for each named member. [393 offline tests and Windows signed out](https://github.com/shiza2xx/AetherFlow/actions/runs/50575367159). Assembly can discover and read those exact retained operations as historical only. Export and recreate still require Geometry. [394 offline tests, signed-out Windows](https://github.com/shiza2xx/AetherFlow/actions/runs/50576932526). |
| `asset_job_photos_export` | Scoped native Geometry export. Revision-checked; writes the same local package as the UI and returns relative paths and, when included, the verified shared sheet map path/hash/source fingerprint. No legacy operation record or external-wait mutation. |
| `asset_job_photos_recreate` | Restore a wholly missing registered Geometry photo folder from exact still-current source bytes and detached receipt. Same operation, manifest, and files; no overwrite, new operation, or route changes. The native Geometry view offers the same explicit recovery only while those conditions hold. |
| `asset_job_photos_read` | Native: verifies the exact selected retained Geometry package by operation ID. Earlier operations are always outdated; no paths, writes, folder scan or fallback. |
| `asset_job_model_import` | Partial: verified inbox GLB, static binary FBX, exact loose OBJ or single-model ZIP for a Geometry module, or GLB for an exact shared-prop `material` baseline. Module FBX/OBJ retain the independently converted GLB and exact original bytes. OBJ additionally pins every referenced material/texture member and verifies the original manifest for mapping, submission and backup. ZIP pins the untouched archive plus the verified GLB and any required original FBX/OBJ members. Registration alone creates no candidate or review. |
| `guided_texture_reference_image_stage` | Partial legacy output submission: stage one verified project inbox image for an exact active texture group, direction and current recipe. Starts no provider, does not replace or approve, and does not advance. |
| `guided_texture_reference_batch_stage` | Partial legacy batch output submission: two to eight exact empty Texture Reference slots with per-image lineage and a combined byte budget; one saved revision after all inputs verify. No approval or progression. |
| `guided_mesh_slot_stage` (binary FBX) | Partial legacy pending mesh submission: one exact original FBX in a vacant Character mesh slot; native Blender conversion retains the pinned original and a separate GLB. No automatic replacement, review or progression. |
| `guided_view_history_list` / `guided_view_history_restore` | Partial legacy candidate history for exact active Color/Depth slots. Only Depth with its original current Color version and hash can be restored to pending. Reopening Color marks dependent Depth stale. No approval or advance. |
| `guided_texture_reference_history_list` / `guided_texture_reference_history_restore` | Partial legacy image candidate history: exact active native texture reference group, face and partition; read verified earlier hashes, restore only as pending with the active-lineage proof. No approval or progression. |
| `asset_job_shared_sheets` | Scoped read-only listing of the current accepted native sheet and verified members; no imports or submission. |
| `asset_job_shared_import` | Partial: register one verified inbox GLB, static binary FBX, loose OBJ or single-model ZIP for the whole accepted sheet and owning job. FBX, OBJ and ZIP keep pinned originals and a separate working GLB, including in backups. OBJ requires exact expectedSidecars. No pending review or split. |
| Native whole-sheet model chooser/drop | A single GLB, static binary FBX or OBJ with its referenced materials/textures selected directly from disk can join the exact accepted sheet. Local verification queues Pending only; it does not use the MCP inbox, approve or advance. FBX originals and complete OBJ bundles survive backup. |
| `asset_job_shared_submit` | Partial: verify one registered whole-sheet GLB in local Blender and append a job-owned Pending source. Fresh replay reuses Pending or Accepted; a rejected return needs a new explicit submit. The tool never decides review or partitions the model. |
| `asset_job_create` | Partial: saved native Composite / Prop Set drafts, isolated at Source. No job editor, catalog, source, runs or exports. |
| `asset_job_list` | Native manual Prop jobs by default, or active Composite / Prop Set drafts; archived jobs are excluded. |
| `asset_job_get` | Native manual job and Review slots, or exact active Asset Studio draft. Optional exact Manual Images prompt metadata (single Color Front default, explicit batch-mode required role); unverified Geometry photo export pointer; saved whole-sheet submissions, prop partitions, material review and scene decision summaries with the saved accepted scene ID. Archived jobs must be restored explicitly through the UI or the checked archive tools. |
| `asset_job_update` | Partial Source brief edit, exact-source crop update/reset, image via `sourceGallery` (exact `replaceSourceSha256` permits replacement before any catalog or Planner link), or separate explicit adjacent stage navigation. Transitions require exact job revision and prior stage and reuse native gates (source/reference plan, current accepted catalog, current accepted views). The saved stage is not build readiness. No catalog proposal, approval, jumps or generation. |
| `asset_job_catalog_submit` | Saves a Pending Composition proposal or an exact same-instance transform correction in verified Composite Assembly; human review is separate in GPUI. |
| `asset_job_submit_outputs` | Native `mode:"manual-images"` for 1–8 exact project-inbox Color/Depth returns in one checked Book commit. Use current role pins from `asset_job_image_context`; prior paired Color must already be approved for Depth. Pending review only. Other legacy categories and provider returns remain separate. The original single-file `asset_job_image_stage` endpoint stays available. |
| `asset_job_manual_image_prompts_save` | Manual Images text only: strict single Color Front by default; `mode:"batch"` for 1–8 supported required roles, partial results and one checked commit without overwriting current text. No terminal dispatch, generation, import or human review. |
| `asset_job_list_deleted` | Scoped metadata list for reversible native archived Asset Studio drafts, with saved stage and linked-record summary. |
| `asset_job_delete_preview` | Exact state proof for explicit reversible archive or restore of one native draft. No writes. |
| `asset_job_delete` | Reversible native archive requiring matching action and exact current preview proof; never deletes files. |
| `asset_job_restore` | Restore exact archived draft with matching restore proof, keeping files, links and saved stage. Does not open or advance. |
| `plan_get_context` | Native endpoint (see scope below) |
| `plan_start` | Partial: explicit Character or Asset Studio creation/resume for one selected task in a verified whole plan. No implicit creation, fan-out links, approval, or session launch. |
| `guided_components_list` | Native compact, read-only component list for an exact project/card/revision. Verifies saved segmented sources, inventory and active partition; text, group and head/body filters with pagination. Does not generate an inventory or include mesh arrays. |
| `guided_character_create` | Native closed creation of one empty Character card at Source artwork, with optional description and exact project-bound saved creation key. Identical retries return the same card; changing inputs under the same key or replaying an archived card is refused. No selection, reference, Planner attachment, generation, or stage advance. |
| `gallery_import` | Native staged append to an active Gallery concept; no implicit concept or production card creation |
| `guided_workflow_get` | Native read-only status across all sixteen saved stages. The exact actions exposed at each stage are listed separately. |
| `guided_next_actions_get` | Native endpoint: file slots and honest readiness |
| `guided_candidates_list` | Native active manual mesh slot history (four head/body slots); exact project/card/source/revision and native candidate IDs. Manifest metadata only. |
| `guided_candidate_restore` | Native manual mesh version restore with slot-bound ID and SHA-256; one new pending version, preserves original FBX/OBJ/glTF provenance and prior records; immediate exact replay only. |
| `guided_handoff_inspect` | Native read-only checks for current mesh-generation (16 color/depth inputs), segmentation (two original GLBs), or one exact texture-reference group. At Stage 9, explicit `allGroups:true` reports each group’s blockers in saved order and offers batch preparation arguments only when the same preflight gate passes. Reports verified bytes and blockers. Checks only the matching project-local package (missing, verified, unverified); does not attest external exports or delivery. Separate `guided_rig_handoff_prepare` verifies or prepares one local mesh-only FBX package at Manual Rig Handoff, with the same exact receipt as the native export. It does not submit, choose an external destination or advance. `guided_rig_handoff_verify` checks managed rig receipts; early external export and delivery are not checked. |
| `guided_handoff_export_directory` | Partial: reissue exact saved Rig files or current verified early Mesh/Segmentation in a project-managed folder without overwrite. At Stage 9, `mode:"texture-group"` reissues one already verified group as a separate project-managed directory with original FBX, paint references and a receipt. Validated repeats reuse it; stale, damaged or partial copies are refused. Explicit `mode:"texture-groups"` reissues every already-prepared group from one ordered, revision-bound receipt, after verifying all source packages. An interrupted delivery identifies already verified groups and makes no overwrite or stage change. External folder selection stays native and manual. No generic ZIP or legacy registry lookup. |
| `guided_output_batch_submit` | Narrow native equivalent `guided_view_batch_stage`: local color/depth views only; separate `guided_mesh_pair_stage` returns the initial head/body pair. At Assembly and head fit, `guided_texture_return_batch_stage` files 2–8 distinct exact partition group GLBs, capped at 256 MiB total. All inputs are verified before one Route commit; they stay Pending and do not advance. Supported native staging commands have scoped exact replay; the legacy artifact-ID protocol is not implemented. |
| `guided_color_view_revise` | One checked revision of a pending Character Color view at Views before that slot has a Depth input. Use exact version/SHA from `guided_workflow_get.colorViewRevision`. Previous image and unrelated pairs stay intact; all Views still need the usual native confirmation. No correction of approved downstream inputs. The real stdio fixture in CI 50478278353 verified reopen/history, neighboring Depth bindings and refusal of stale or paired requests. |
| `guided_depth_view_revise` | Stage one distinct version of an existing pending Depth via `guided_workflow_get.depthViewRevision`. Requires the exact current Depth and its unchanged paired Color versions and SHA-256 values, and the active Character revision/source. A stale Color pairing is refused even if the caller supplies updated pins. An optional 1–2,000-character note is retained on the exact new Depth version. The history read exposes the current version and its note separately from older restorable entries; restoring image bytes does not copy its note. The previous Depth and Color remain intact. No approval or progression. |
| `guided_manual_image_prompts_save` | Native manual prompt batches (1–8 outputs) for current Color or Depth slots, or Front/Back of one exact Texture Reference group. Each output requires the lineage returned by `guided_manual_image_prompts_context`; Depth uses the exact paired Color and bundled style, Texture uses the exact partition/group and accepted Color. Fresh valid outputs can be saved together with per-slot results; existing text is not overwritten. No provider dispatch, generation, review, or stage advance. |
| `guided_handoff_prepare` | Partial: prepare or reverify one native Stage 9 texture-group folder, or explicitly prepare all groups of the exact active partition after read-only preflight of every approved pair and existing package. A later concurrent failure reports already verified packages; nothing is replaced. For Depth Head/Body, segmentation, one texture group or manual rig ZIP preparation, use the separate scoped `guided_handoff_archive_prepare` and the matching receipt. This does not implement legacy artifact registration, delivery or stage changes. |
| `guided_source_add` | Native closed equivalent for one checked active Gallery image at the existing card's current Source artwork stage. No legacy artifact IDs, paths, approval, card selection, or stage advance. |
| `guided_output_submit` | Narrow native staging for one explicit local file: `guided_color_view_stage`, `guided_mesh_slot_stage`, or `guided_texture_return_stage` (one current Stage 10 group, Pending only). Does not use legacy artifact IDs. Separate `guided_rig_return_stage` files the exact binary rig FBX from the local model inbox at Receive rig, pinning the handoff; filing does not replace a different saved return, run Blender, audit or advance. |
| `guided_context_get` | Partial: read a verified native Source note, explicit Reference Plan context, or an exact empty Color, Depth or Texture prompt slot for the current Character revision and artwork. Source and the exact Color, Depth or Texture prompt report a matching previously recorded native acknowledgment, not a validated draft, accepted prompt, or approval. Texture checks the exact group and Front/Back side against the current guide and accepted Color. [Offline CI 50569087006](https://github.com/shiza2xx/AetherFlow/actions/runs/50569087006). No Codex launch, paths, bodies, backend identifiers or writes. |
| `guided_context_ack` | Exact caller acknowledgment for an already-saved native Source/Reference Plan/Color/Depth/Texture context and exact current inputs. Requires the request SHA and complete skill hash map; recorded separately from the successful app-owned provider receipt. Does not prove provider delivery, send, or advance. Other contexts are not covered. |
| `guided_surface_run` | Partial: build `inventory` or `prepare-groups` at native Character Prepare component groups from the exact active segmented Head/Body SHA pair. Grouping requires the same saved inventory SHA and complete component assignments. `assemble-returns` prepares one separate native Assembly candidate from the exact accepted GLB of each named group and the same partition. After explicit human acceptance of the fit, `rig-source` generates the verified mesh-only FBX and local baselines and records the next native Handoff stage. With an already-filed native returned FBX, `restore-rig-materials` restores one mapping candidate from the exact current handoff and FBX; separate audit and human review remain required. No arbitrary paths, external upload, approval or real rigging. Other legacy surface modes are separate. |
| `guided_head_fit_run` | Native stage 10: stage a separate fit BLEND, textured GLB preview and audit from the exact manually accepted textured assembly. Explicit translation, XYZ rotation in degrees and uniform scale. Preserves body, source and stage; manual inspection/approval remains required. |
| `guided_validate` | Partial: native independent local Receive rig audit for one exact saved mapping proof, stage 13. Produces or re-verifies exact structural audit and separate rest-pose GLB without approval or stage advance. Does not verify deformation visually or run Unity. Also supports explicit `texture-repair` / `keep` on the exact approved texture base, generating a separate read-back audit and GLB without changing materials; discover `savedTextureReaudit` for an existing native one-map Base Color or tangent Normal repair of the returned rig. That path reopens verified scratch copies, requires exact prior preview and uniquely recorded predecessor when applicable, freshly verifies up to three native audit steps and matches the packed map, geometry, UVs, skin, untouched material graphs and exact saved preview. No edit is applied or rewritten; longer histories are separate. Discover `savedWorkbenchReaudit` for the exact active ordinary manual Workbench correction, Pending or accepted, and at most three uniquely bound steps from the approved returned rig. The audit re-opens verified stored copies of each prior model, independently checks the model and prior proof, and does not change approval. Discover savedScopedWorkbenchReaudit for one direct native Pending object-scoped operation; the exact checkpoint, recipe, target set, protected objects and saved preview are independently verified without touching the editable copy. When the saved operation names a sealed mask request, the exact request ID is required, and the reopened packed maps are independently checked for unchanged outside-mask pixels and alpha. Scoped multi-edit histories and moved/restored original operations remain separate. Also supports `weight-cleanup` for the exact current deterministic Cap/Keep candidate, including a selected native joined rig with independently verified join lineage: fresh local read-only audit on verified temporary copies, matches registered weight rows, non-weight state and rest GLB bytes without rewriting any project file. Discover `savedWeightReaudit`. `finish` uses `savedFinalReaudit` for the exact retained native candidate: generates provenance only in private scratch with a reviewed exporter, requires identical GLB bytes, independently audits a verified copy of the registered GLB, and never publishes, writes the project or claims Unity import. No mode approves or advances. Other legacy steps are not yet exposed here; read-only saved rig audit remains `guided_rig_return_verify`. |
| `guided_correction_submit` | Partial: exact accepted native Texture reference, with a distinct checksum-bound inbox image and retained correction note and prior approved image history. Human review is separate. The exact note is visible on the current native review row and matching Versions history. Color, Depth and mesh corrections have separate native workflows. |
| `guided_weight_prepare` | Native stage 15: explicitly keep compliant weights or cap a separate candidate to four influences from the exact approved texture master. Independent local structural audit and rest-pose GLB preview; no human approval or advance. |
| `guided_export_prepare` | Native stage 16 candidate only: prepares and independently reopens one exact GLB from the approved weight master, with an audit report. Get exact arguments from `guided_workflow_get.finalExportPrepare`. Does not approve, issue a delivery, or run Unity. |
| `guided_session_binding_get` | Partial: exact native local-only Character binding diagnostic; verifies the app-owned header or exact first-send receipt and work/profile ownership, omits paths and identifiers, and never verifies provider/account/thread/running state. Shows the native recovery action only for a pending receipt that still matches the current route; nothing is resent. |
| `guided_session_binding_repair` | Partial: open Source for the exact app-owned pending first-send in the selected Character of an opted-in live native Characters window. Requires the current route, artwork pins and a fresh window navigation target. Opening waits for native paint and does not restore a binding or contact Codex. The user can explicitly choose Verify without resending; the existing recovery separately checks the exact provider thread and owner. Arbitrary legacy session replacement is not implemented. |
| `guided_asset_preview_status` | Partial: verifies saved native preview bytes and source binding for the active returned-rig, Texture repair, or Weight cleanup BLEND. No live conversion, legacy processing identity or general artifact job status. |
| `guided_asset_preview_retry` | Partial: restore a wholly missing returned-rig or active Texture repair rest GLB, or a separate active unjoined Weight cleanup rest GLB, only if the audited lineage, exact BLEND, workflow revision and regenerated preview all match. No overwrite, new approval or live deformation checks. Other preview kinds are separate. |
| `guided_material_audit` | Partial: verifies saved native Texture repair evidence for the exact active BLEND (recorded Base Color/Normal targets and saved repair report). Original broader derived-preview audit of all channels, UVs and dependencies is not covered; no new scan or Blender run. |
| `mcp_diagnostics_get` | Native stdio liveness for this verified scoped request. Client, previous tools/list delivery, and external provider readiness are not inferred. |
| `model_workbench_asset_preview_status` | Native: exact approved Module GLB preview readiness, or read-only status of the saved proxy of an exact active accepted Shared Prop material (`source`, `expectedPreviewSha256`). Reports an intact registered preview or a verified missing file; damaged bytes are refused. Does not run Blender, write files, or confirm a rendered window. |
| `model_workbench_asset_preview_retry` | Partial: retries only the missing saved proxy of an exact active accepted Shared Prop material. Rebuild must match the saved preview hash and audit; damaged or existing different bytes are not overwritten. No approval, new candidate, or stage change. Does not cover arbitrary legacy Workbench sources. |
| `ui_get_context` | Exact live project window with explicit temporary read-only config, fresh paint acknowledgment, no saved-state fallback. A verified Character Review frame identifies the actual displayed slot and hash. |
| `ui_navigate` | Partial: opt-in for top-level screens, exact current/earlier Character step and exact saved Asset Studio job including Geometry and Assembly. Confirms paint and protects drafts; opening a saved stage does not start readiness workers; no role/artifact or workbench routing yet. |
| `model_workbench_open` | Native approved Module panel in already-open Asset Studio Geometry only. Temporary navigation access and exact job/revision/item/GLB digest required. Confirms the matching panel paint, not a 3D render. No Blender, model edit or project write. |
| `model_workbench_get_context` | Read-only context for the exact Character Texture repair source or approved Geometry Module. Checks saved source and lineage without reading arbitrary paths or opening a renderer. |
| `model_workbench_prepare_request` | For a native Character at Texture repair, creates a portable local inspection/texture Markdown brief for the exact approved BLEND, exact original color images, eight Color views and verified accepted texture references. Repeating the same brief reuses the saved bytes. No depth-as-color, temporary paths, Blender, edits, agent launch or approval. Asset Studio Module geometry/inspection briefs remain ephemeral and read-only; shared-prop variants are separate. Native Texture repair can save an inspection-only brief with the same exact source binding. The action neither sends the request nor launches an agent. Separately, **Inspect model and maps** opens the verified Texture repair BLEND in local, read-only Workbench; **Back to Texture repair** returns to the same Character without writing the source or stage. For a verified Base Color or tangent Normal binding, **Paint area** and **Erase area** mark the packed image, and **Export marked map** saves an exact original, marked preview, binary full-size PNG mask and binding manifest in an explicitly chosen external folder. Strokes are saved against the exact Character, approved BLEND and packed image, can be reopened or recovered in a native backup, and stale brush revisions cannot publish. **Prepare texture request** saves a local request.md that pins the exported original, marked preview and binary mask alongside the exact original artwork, eight Color views and accepted texture references. **Copy prompt** rechecks the exact saved packet, Color references, map and active Character draft before copying to the local clipboard; refusal does not replace the clipboard. It does not start Codex, send the request, edit the model or finish Texture repair. Mask output is limited to 16,777,216 pixels at original dimensions (a 4096 × 4096 map meets the area limit, subject to the other budgets); larger inspectable maps keep their brush drafts and cannot export a mask. |
| `model_workbench_begin_correction` | Native texture-only scoped checkpoint and editable copy for exact mesh names in the verified preview. Does not run Blender or submit. |
| `model_workbench_submit_correction` | Character Texture repair only: audit one exact saved Workbench operation with local Blender and stage a separate Pending BLEND + GLB preview. Requires original operation ID and revision. No path, rig/geometry update, approval or advance. The native Stage 14 folder action remains separate. |
| `model_workbench_character_open` | Exact active Character and Texture repair BLEND in an opted-in native window, with current `editorOpenTarget` and matching Character and artifact SHA-256. MCP paints a confirmation, never launches Blender or reports Workbench opened. An explicit native click starts the existing read-only Workbench inspection, and Back returns to Texture repair. No arbitrary path, project write, second mode or stage advance. |
| `model_workbench_open_blender` | Registered for the exact live Character Texture repair window. An opted-in MCP client can request a visible confirmation for a registered working BLEND pinned by operation ID and SHA-256. The request itself cannot launch Blender or open a caller path; explicit native approval is required. Assets use their separate Module and Shared Prop confirmation commands. |
| `character_delete_preview` | Native exact state proof over one Character and its saved Route and Review; explicit archive or restore mode. No writes. |
| `character_delete` | Reversible archive of one exact Character with matching proof; retains all files. |
| `character_restore` | Explicit restore of one exact Character with matching proof; retires obsolete write authority without opening the card. |
| `character_list_deleted` | Bounded read-only native list of archived Character cards. |
| `texture_annotation_list` | Read saved native pixel notes on exact Assets Current/Candidate GLB, or list native Character brush drafts on the exact approved Texture repair BLEND and workflow revision. Character bindings are verified in temporary local Blender inspection before presenting a draft digest. Read-only for the project; no mask export, provider or legacy operation ID. |
| `texture_annotation_get` | Read one exact Assets `noteId` from the list, or a Character `draftSha256` with the same approved BLEND and revision plus a bounded page of brush strokes in original-image pixel coordinates. Stale drafts refuse rather than pick a newer operation. Does not prepare a repair package or change model data. |
| `texture_annotation_prepare_repair` | Prepare the existing Assets pixel-note request, or a Character request from the exact current saved brush draft, approved BLEND, approved Color references and a defect note. Character accepts one fresh draft receipt or a selection of two to eight distinct packed images (up to 32 Mi pixels total). Each selected image has an original, marked preview and full-size binary mask in one project request with a shared manifest and Markdown. Batch manifest retains each verified material/UV binding. No receipt is saved if a selected mask is invalid; native backups retain the exact files. Reordering a selection and repeating the same intent with a fresh scope reuses the same intact receipt. No arbitrary destination, model edit, candidate approval, provider or agent launch. Local Blender checks the Character map. |
| `storage_layout_status` | Native relative project or exact active Character storage roles. Does not probe folders or expose absolute paths for Electron layout. |
| `storage_audit` | Native registered portable closure only, scoped to the project or one active Character. Bounded content SHA-256 checks report mismatches, unchecked budgets and closure failure. No file walk, cleanup, backup creation or legacy migration. |
| `storage_migration_status` | Not yet |
| `storage_migration_plan` | Not yet |
| `storage_migration_apply` | Not yet |
| `storage_migration_rollback` | Not yet |

For a saved Character rigged join, the Weight cleanup screen can select the
exact fully drawn joined preview as its input, or switch back to the original
texture master before making a weight candidate. This is a separate native
choice from acceptance of either textures or weights. Standard cleanup still
writes a candidate; Final export remains gated by explicit weight approval.
The selected join receipt and both masters stay in portable backups. Reopening
Weight cleanup clears its active input choice; it does not discard either
model. The original-source MCP weight prepare, manual edit, and transfer calls
refuse a selected joined input rather than silently using the other file.

The native `guided_handoff_export_directory` reissues the exact saved Rig receipt and FBX, or materializes the active early mesh/segmentation handoff from an explicit exact receipt offered by inspection. It does not overwrite partial or changed directories, register a new Rig receipt, or advance the route. Texture group preparation stays separate.

The native Current-material / Candidate-wire comparison can reuse images from
either already-open exact revision. It verifies both saved files again and
can decode only a bounded number of additional texels across the pair. It
never resizes the model or textures, and the Candidate wire is still a
geometry comparison, not a preview of its colors. For high-resolution
models, open one saved revision first. Review the two versions separately
if the new texture data still exceeds the overlay's allocation budget.

The GLB final-delivery audit classifies triangles from Blender's reopened
armature bindings. A mesh with corrective shapes can acquire its mesh-data
label on reimport, so its display name alone is not a skinning test. Exact
raw GLB node/skin binding, triangulation, per-corner and material checks
still run independently. An importer-normal failure is distinguished from
a failure of the raw GLB normal accessor; neither is accepted.

### Verified chat: one Depth prompt

On the current Views stage, after checking the saved Codex conversation, the
empty Depth row can ask for a text prompt if the matching Color view exists.
Only two ordered images travel with the request: the verified current Color
for that same part and direction (pending human review), then the bundled
Depth example for grayscale representation only. The prompt does not use a
different Color direction, the original artwork, or a previous Depth
candidate as a fallback. The reply does not save a prompt, submit an image,
accept a pair, or advance the stage.

The offline App Server fixture verifies the typed image paths, order and
hashes, and rejects missing or damaged references and a same-byte replacement
of the paired file during resume. This is not a real provider run or a
generated Depth image.

## Pending image revisions in native MCP

The native Texture Reference commands accept exact pending-version pins for
single and atomic batch replacement. A batch refuses all writes when any
member is mismatched. Accepted Texture References still require a separate
correction proposal and human approval. The Rust-bundled Stage 9 guide now
describes the native commands instead of the Electron artifact-ID command.

The native Views batch supports a pinned pending Color replacement before
there is a Depth paired to it, including adding the first Depth in the same
transaction. To update an existing pending Depth, specify both its exact
current version and the unchanged paired Color. A note on that Depth
correction is retained with its exact revision, not with the Color or
neighboring image. These operations do not approve images or advance the
workflow. Generic Electron artifact-ID submission is not implemented by
these slot-specific native commands.

## Remaining acceptance and functional parity

These checks still gate a claim of complete Electron replacement, not the
browser-tabs redesign. Keep Electron usable until the live workflows pass.
The table above also records intentional scope limits and actual unported
legacy modes; do not treat every `Partial` row as merely an unrun test.
Distinguish an equivalent native UI workflow from an agent-accessible mode
before deciding a remaining row is covered.

Windows CI (50403033668) installed native 0.1.6 over 0.1.5 in the same
custom folder and reopened the saved Character. This was a manual overlay.
The native updater's signed staging and Windows handoff passed fixture tests
(50400924527); a live update from the signed GitHub native feed is separate.


Browser-shaped tabs and the bilingual Home were exercised in a real Linux
window (50436015707): native pointer reorder/close, static OBJ and oblique
camera retained when switching tabs, Russian after restart, and Home scroll
at 1040 × 650. In that same run, a Windows test verified recently opened
project identity across restart, including two distinct projects with the
same name. These do not prove live Codex, rig/map editing in switched tabs,
or a signed installer update.

Windows and Linux checks ran green in 50442215005. Real Linux GUI input
created two disposable projects, restarted, clicked the non-active one on
Home and opened that exact root in Characters. The same run checked native
tab drag/close, saved language, 1040 × 650 scrolling with populated recents,
and animation off after an unforced restart. The installed Windows bridge
checks used a disposable signed-out profile, never a live account.

Windows installer CI (50441356269) passed fresh install, manual 0.1.5 →
0.1.14 overlay with a distinct executable, exact saved Character reopen,
Start Menu link, and a native application window. This internal package
includes the new Home, Codex review strings and saved motion preference.
The updated report editor was compiled after that package. Neither check
validates a signed GitHub feed update end to end or a live Codex account.

Full ordinary Linux Rust suite (50444795581) passed: 384 tests in the
general serial run and 7 memory-supervisor tests in a fresh child test
binary, 0 failures. The ordinary command left 127 opt-in tests ignored;
separate jobs ran the synthetic Codex, update, and application scenarios
listed above. No account or real Unity Editor was used.

Native project MCP acceptance (50448323053): all eight standalone smoke
scripts ran against the built Rust executable over real stdio with
disposable projects. Covered Planner and saved MP4 evidence, exact Gallery
source and Character task preparation, task-to-Production links, Composite
and Prop Set drafts, and separate manual Color, Depth and Texture prompts.
The scripts also confirmed wrong-project plan/export requests did not
change either project, and the project export tool could not deliver an
unbound FBX without the live application’s consent. These are local fixture
checks, not live Codex, provider generation or Unity Editor acceptance.

Home screenshot review at 1040 × 650 found overlapping labels in the Russian
Characters card even though the scrolling smoke test passed. The cards now
keep their intrinsic content height and the Home page scrolls instead of
squeezing the rows. The native before/after-scroll Russian captures and the
English Home capture in 50449282430 were inspected after the fix: captions,
lists, and descriptions are separate, and all six cards can be reached.

The native 3D Workbench now localizes the inspector navigation (Objects,
Materials, Bones, Clips, Marks), primary inspection/map controls, and motion
controls. The same disposable OBJ opened in English and Russian in
[CI 50481819327](https://github.com/shiza2xx/AetherFlow/actions/runs/50481819327).
The Russian render at 1040 × 650 was also inspected directly. This check
covered the static inspector; motion labels compiled but were not
exercised with an animated file in this localization check. Follow-up
[CI 50483523092](https://github.com/shiza2xx/AetherFlow/actions/runs/50483523092)
also verified the localized inspector title and the actual Materials tab in
separately cropped regions at 1040 × 650. Model filenames are unchanged.

Asset Studio localizes its draft list, new-job form, and primary Source
controls in Russian while retaining English and the same draft and action
IDs. In [CI 50485885998](https://github.com/shiza2xx/AetherFlow/actions/runs/50485885998),
native input opened Assets → Asset Studio → New Job in a 1040 × 650 Linux
window. The captured unsaved form was also inspected directly: required
fields, type options, and both bottom actions were visible without overlap.
Follow-up [CI 50491675775](https://github.com/shiza2xx/AetherFlow/actions/runs/50491675775)
used the localized name, target and reference dialogs in the same native
Linux window. It rejected a missing reference before creating an index or
source directory, saved Cyrillic text in one Manual Prop Set, and restarted
to reopen the exact draft on Source. The saved index stayed byte-identical
on reopen; original PNG bytes and the registered preview digest matched.
The Windows job used signed-out adapter tests, not this native form flow.
Follow-up [CI 50496588281](https://github.com/shiza2xx/AetherFlow/actions/runs/50496588281)
clicked through Source → Composition in the same Russian native Linux
window, checked the catalog gate, opened and closed the local prompt
preview, then returned to Source. Opening the preview did not change
the saved index; returning preserved the exact draft and original PNG.
Images, Geometry and Assembly received localized primary controls but
were not exercised in this specific click-through. Windows remained
signed out; Unity Editor and a signed in-app update remain unverified.

[CI 50510386458](https://github.com/shiza2xx/AetherFlow/actions/runs/50510386458)
proved explicit Gallery source replacement over stdio on an unlinked native
Source draft before cataloguing. A missing replacement digest, wrong digest,
or stale job revision left the project unchanged. A same-image repeat kept
the crop; distinct bytes switched the active source, cleared the crop and
kept both original files in the working project. The job and workflow IDs
and Source stage did not change. This is not a legacy workspace importer.

[CI 50507723083](https://github.com/shiza2xx/AetherFlow/actions/runs/50507723083)
verified over stdio that a Geometry export with an accepted shared sheet
returns the existing map's package-relative path, hash and input
fingerprint. The test matched the on-disk manifest and actual map bytes,
matched the published sheet hash, and confirmed the draft index did not
change. A Module-only export returns no shared map. This does not register
the legacy Geometry handoff tool or set external-wait state.

[CI 50526600343](https://github.com/shiza2xx/AetherFlow/actions/runs/50526600343)
verified native MCP preparation of a shared prop sheet from the Images
stage: exact accepted Fronts in catalog order, a fixed 2048 × 2048 PNG
and its map, Pending for manual review. Incorrect roles and duplicate
items leave the project unchanged. A retry reuses that Pending sheet,
and Geometry requires an independent human acceptance. The full Linux
suite and signed-out Windows job passed. Arbitrary sheet dimensions,
legacy IDs and crop/normalize modes are not covered by this port.

[CI 50533375624](https://github.com/shiza2xx/AetherFlow/actions/runs/50533375624)
passed the isolated crop regression and full offline Linux test step.
The native MCP command resolves the exact accepted Color candidate by
item, role, workflow revision, ID and digest. The test read the saved PNG
by its returned digest and matched every pixel at the expected source
offset. The prior accepted file remained unchanged. A bad rectangle or
digest made no changes; an exact repeat with the returned revision
reused the same pending result; accepting it required a separate native
review. This does not read the composited UI preview, crop a job original
or sibling role, or cover batch normalization, guide generation, or a
legacy operation registry. The signed-out Windows job passed separately.

[CI 50534411713](https://github.com/shiza2xx/AetherFlow/actions/runs/50534411713)
extended the Linux offline regression to an explicit Front-to-Side
crop on the same item. Omitting `sourceRole` could not select the
other original and made no changes. The accepted Front crop gave an
exact second crop when named; the Side slot's earlier approval and
image dimensions were preserved and the new Side PNG was Pending
with the Front candidate and its saved color context recorded.
The signed-out Windows check passed separately. Job-original crops are
still not covered.

[CI 50535481386](https://github.com/shiza2xx/AetherFlow/actions/runs/50535481386)
verified the explicit job-original crop in the Linux offline suite.
It cannot switch to the job source implicitly when presented with a digest.
A mismatched expected hash left all files unchanged. The selected rectangle
was saved as an exact-color PNG in the requested Pending Front role,
without changing the original, its preview, or the prior accepted Front.
The signed-out Windows check passed separately. This does not write the
job's Source-stage crop or register a legacy operation.

[CI 50537824192](https://github.com/shiza2xx/AetherFlow/actions/runs/50537824192)
verified native whole-batch view normalization over stdio in the Linux
offline suite, and the independent signed-out Windows checks passed.
Two different accepted gradient Color originals produced centered
silhouettes of common height. Every stored color and alpha value and
the transparent margin matched the expected sampling. The earlier
accepted IDs and files survived; both new views were Pending.
A stale source hash, out-of-bounds second view or repeat while Pending
left the project unchanged. Typed per-view provenance and common batch
fingerprint are saved in native candidate records; this is not the old
`image-map.json` operation registry or an automatic review.

[CI 50541991918](https://github.com/shiza2xx/AetherFlow/actions/runs/50541991918)
verified the shared Geometry guide end to end using stock Blender 5.3
and native stdio. Pending/wrong sources, stale revision and caller file
paths were refused. The accepted GLB and job state did not change.
The 512 × 512 transparent guide and its receipt survived portable restore
byte-for-byte; damaged PNGs prevented both replay and backup. Repeating an
unchanged source verified the saved output and did not add another operation.
The Windows job was a separate signed-out check.

[CI 50543976720](https://github.com/shiza2xx/AetherFlow/actions/runs/50543976720)
passed the native Module guide through real stdio and stock Blender 5.3.
Pending, foreign, or wrong-digest input could not replace the exact
independently accepted Geometry candidate. The job revision and geometry
were not changed. The 512 × 512 guide and its typed receipt survived
portable restore byte-for-byte, and an exact repeat reused both.
The original shared-source guide test also passed.

[CI 50545466128](https://github.com/shiza2xx/AetherFlow/actions/runs/50545466128)
verified a separately approved Shared Prop GLB from an actual Blender
partition. It refused a pending result, the other item's ID and the
wrong digest. The guide receipt named the exact reviewed candidate and
partition receipt, rather than the whole shared model. Replay reused
the same PNG; the guide and receipt survived portable restore without
changing the GLB or any sibling. The whole-source and Module tests also
passed; Windows separately checked the signed-out adapter.

[CI 50547293359](https://github.com/shiza2xx/AetherFlow/actions/runs/50547293359)
verified the native review backend on a real Blender-produced Module
guide: preview pixels exactly matched the recorded PNG, a wrong receipt
or corrupted PNG blocked review, and one explicit decision survived
backup and restore without modifying the model, guide PNG, receipt,
job revision, or stage. The new GPUI controls compiled in this run.
[CI 50553587368](https://github.com/shiza2xx/AetherFlow/actions/runs/50553587368)
reopened a disposable project in the native Linux GPUI window at 1040 × 650,
clicked through Assets and Geometry, opened the exact Blender-produced guide,
and clicked the visible Accept guide control. The saved decision matched the
same guide, while the PNG and receipt remained byte-identical. This was a real
Linux click-through; the separate Windows job did not test this UI.

[CI 50563516064](https://github.com/shiza2xx/AetherFlow/actions/runs/50563516064)
repeated the real 1040 × 650 preview and Accept click after adding catalog
names to Geometry guide review. The persisted fixture independently matched
North wall in the saved guide list and exact opened preview; the same
operation ID and receipt controlled acceptance. The signed-out Windows job
passed separately; it did not exercise the UI.

The dedicated Source-context check in [CI 50550568027](https://github.com/shiza2xx/AetherFlow/actions/runs/50550568027)
passed with a network-denied fixture peer. It distinguished missing binding,
unsaved and verified context, rejected tampered request bytes without
rewriting them, and proved that reopening did not start a turn. The unrelated
X11 navigation assertion for Guide review failed later in that run.
This does not verify a live Codex account or implement generic acknowledgment.

[CI 50565519294](https://github.com/shiza2xx/AetherFlow/actions/runs/50565519294)
verified readback of an already-recorded native Source acknowledgment.
A different saved session binding, request, Character revision or thread
cannot establish acknowledgment. Malformed receipts are refused. Reading
does not send another turn or write the project.

[CI 50567098106](https://github.com/shiza2xx/AetherFlow/actions/runs/50567098106)
verified explicit Reference Plan context and exact empty Depth-slot context.
Reference Plan readback does not select or approve a draft, and an
acknowledged context does not imply that valid Markdown was returned.
Depth revalidates the matching Color parent and bundled style image; a
sibling slot cannot reuse the saved target's context.

[CI 50567993941](https://github.com/shiza2xx/AetherFlow/actions/runs/50567993941)
verified the same guarantees for an exact empty Color slot, including
saved artwork, the same-part conditioning image, rejection of an
occupied or incorrect target, and rejection of damaged context bytes.
All four dedicated tests ran with a network-denied fixture. The
separate Windows job was signed-out; no live account was exercised.

[CI 50523024788](https://github.com/shiza2xx/AetherFlow/actions/runs/50523024788)
verified the shared sheet input fingerprint on exact retained Geometry
photo receipts over stdio. A second export did not replace the first
operation's verified map evidence. Corruption of the older map failed
only that receipt, and the newly exported operation remained readable.
A Module-only receipt reports no sheet map fingerprint. Reads add no
files and expose no paths; this is not the legacy Geometry handoff mode.

[CI 50504788368](https://github.com/shiza2xx/AetherFlow/actions/runs/50504788368)
also exercised the Russian Reference Plan controls with native clicks in a
1040 × 650 Linux window. It enabled the plan, prepared local inputs, and
copied the prompt without submitting it. It refused Import when `plan.md`
was missing, showed Russian guidance and left the index unchanged. It then
imported the exact valid UTF-8 bytes and verified the stored digest, opened
and closed the accepted preview on Source without changing the saved index
or source image, and advanced only after a separate Continue. The Windows job
checked the signed-out adapter, not this window flow.

Asset Studio archive controls and notices now have Russian and English
labels. In [CI 50517171564](https://github.com/shiza2xx/AetherFlow/actions/runs/50517171564),
native Linux input at 1040 × 650 opened the Russian confirmation and
cancelled it. Cancelling preserved the exact draft index, returned to
Composition, and kept the original PNG and saved preview digest.
[CI 50520091881](https://github.com/shiza2xx/AetherFlow/actions/runs/50520091881)
passed the complete native Russian archive/restore flow at 1040 × 650:
explicit archive removed the disposable Composition draft from the active
list, Restore returned it to the active list at the same stage, and the
draft/workflow IDs, Reference Plan binding, original PNG, and preview
stayed exact. The lifecycle generation advanced only on archive and restore.
The Windows job was signed out.

The Character rig route now localizes FBX preparation, the manual Tripo
package, returned FBX import, material restoration, independent audit and
rest-pose controls. [CI 50518500880](https://github.com/shiza2xx/AetherFlow/actions/runs/50518500880)
compiled that change, passed 384 main Linux tests and 7 memory-supervisor
tests, and passed the Windows signed-out job. The same run's native
archive scenario stopped before Restore because sparse OCR did not see
the painted Restore button. The updated archive notice was seen in
the live Linux window and correctly omitted a Planner link for an
unlinked draft. That run does not exercise the localized rig controls
in a native window, generate a new rig in Tripo, or validate deformation.

Shared Prop preview status and recovery passed with stock Blender 5.3.0
in 50456979863. The targeted test checked a present accepted proxy, refused
a damaged proxy, diagnosed the deliberately removed file without launching
Blender or writing any project member, and explicitly retried to recreate the
exact saved bytes. Human review, source, backups and neighboring assets were
preserved. The same run passed the ordinary Linux suite (391 tests) and
Windows signed-out checks; this is not live Codex or Unity acceptance.

Latest Windows preview check (50450595200) installed 0.1.17 over 0.1.5
in the same folder and passed fresh install, distinct executable, exact
saved Character reopen, Start Menu link, native window and project
preservation. This package includes the corrected Home card layout and
the current Planner and Unity report forms. This build was unsigned and used
`windows-codex-preview` (opt-in, not the default Windows build). This is a
manual installer overlay, not an in-app update or authenticated Codex test.

The Linux fixture suite is not a Windows or Unity acceptance run. Keep the
Electron version usable until the following scenarios are proved; legacy
project migration is not part of this cutover.

- **Windows desktop.** Run the real native UI and check assets, keyboard input,
  persistent projects and reopening a bound Character. The application
  adapter launched the pinned Windows CLI and detected a signed-out ordinary
  .codex account in a disposable home (Windows QA run 50364067791). The CLI
  configuration stayed unchanged, aliases were refused, and no turn was
  sent. Windows Production remains disabled until scope and actual
  authenticated use are verified; the Windows installer launch and saved
  project upgrade are separate tests.
- **Unity round trip.** In an isolated Unity project, import a verified model,
  check available animation and materials, then verify that the actual
  captured report attaches to its Planner task and preserves its evidence.
  A locally created report fixture is not this test.
- **Real production session.** Check owned-thread reopening and continuation
  against an authorized provider. An offline test peer validates scoping and
  re-opening mechanics, not an authenticated account, active provider thread,
  or provider-side context acknowledgement.
- **Representative rig delivery.** Run the whole Character route, including
  an interruption/restore, on a representative rig. GLB playback matches
  the deformation encoded in the same GLB; it does not reproduce Blender-only
  Preserve Volume. Do not use a passing preview as approval of a delivery
  or remove corrective forms to make a join or validation pass.

### Offline Unity Report → Planner regression

The disposable-project MCP fixture publishes byte-exact PNG evidence to the selected
Planner task even when another task shares its title. Report publication does not
complete the task; the dependent task remains blocked until an explicit Done update.
The paired Assembly fixture distinguishes the live revision from the original sealed
Geometry revision. [CI 50578691849](https://github.com/shiza2xx/AetherFlow/actions/runs/50578691849).
This exercises the local application and does not launch Unity Editor.

The Assembly unique-instance dialog now uses RU/EN selection, progress and
confirmation copy without changing model approval or save behavior. [CI 50580012703](https://github.com/shiza2xx/AetherFlow/actions/runs/50580012703)
compiled the change; no manual bilingual click-through of this dialog was recorded.

The texture package panel now uses RU/EN labels for preparing and opening the
same native package, including ready/partial counts and stale-package recovery
copy. This is a UI text change, not new custody or file behavior. [CI 50581286514](https://github.com/shiza2xx/AetherFlow/actions/runs/50581286514).

Shared GLB and material intake, review controls and Geometry status lists now
follow RU/EN for primary actions and progress. Import without a queued version
stays distinct from Pending review. Existing save and cancellation semantics
are unchanged. [CI 50583928377](https://github.com/shiza2xx/AetherFlow/actions/runs/50583928377);
not a manual bilingual UI run.

Component-mapping controls and copy feedback now use RU/EN. The generated
request text, exact source check and clipboard-only behavior are unchanged.
[CI 50585874884](https://github.com/shiza2xx/AetherFlow/actions/runs/50585874884).

Direct `guided_mesh_pair_stage` accepts an optional `idempotencyKey` for retry after response loss. An exact request can return the same response while the resulting route revision is current, after rechecking the saved models and original source bytes without opening the inbox; a different request cannot use that receipt. The receipt is written with the pair in the same revision. `guided_mesh_zip_stage` has the same scoped retry for an exact archive and member request; it rechecks the published original members, not the removed inbox archive. Neither command implements the generic Electron artifact-ID protocol.

`guided_view_batch_stage` accepts an optional exact replay key while the published route revision is current. A lost response can be retrieved after removing the inbox originals; managed view bytes and the exact saved Color parent and source for a Depth return are rechecked. This does not change approval or implement legacy artifact IDs.

`guided_texture_reference_batch_stage` also supports exact optional retries in the same published revision. The original ordered group and slot inputs and the pending managed images, group geometry, and Color lineage are all checked again; the retry does not need the inbox or approve a result.

`guided_texture_return_batch_stage` supports opt-in exact replay in the resulting route revision. Replay validates the same ordered pending group GLBs, partition receipts and saved source geometry, without opening the inbox, rerunning Blender, or approving any group.

`guided_mesh_slot_stage` accepts an exact local loose glTF 2.0 JSON plus every referenced BIN and image pinned in `gltfManifest`, for one empty initial or segmented model slot. The native repacker retains the originals and generates a self-contained GLB without Blender; no remote URI, unused sidecar pins, replacement, approval, or stage advance. Pair/ZIP glTF submission is separate.

`guided_mesh_pair_stage` also supports a pair of loose glTFs, or glTF with self-contained GLB, loose OBJ, or static binary FBX with exact per-source manifests and the shared encoded input budget. Both slots and retained sources publish in one revision. Exact replay checks the originals after inbox removal; Loose glTF inside ZIP is not supported by this command.

The Geometry whole-sheet desktop picker and drop handler accept a single-model ZIP as well as GLB, FBX and OBJ. ZIP intake checks the selected file and accepted sheet, preserves the original archive and verified working GLB, and creates only a Pending candidate. The targeted Blender test covers a nested OBJ/MTL/PNG bundle, no-write cancellation/malformed refusal, exact replay, and byte-for-byte backup restore; it does not exercise OS-level Windows input.
