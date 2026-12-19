# AGENTS.md: FastApiClient

Notes for AI agents and contributors. Read this before changing anything.

## What this is

A **light and fast** REST API client for Linux, in Rust + Slint: projects with nested folders, environments and `{{variables}}`, `$response` chaining, Insomnia v5 import, a response panel. Priorities: fast start, low memory, simplicity.

## Layout

```txt
Cargo.toml                workspace, release/fast profiles
crates/core/              UI-independent logic (settings.rs). No Slint here, so a CLI can reuse it
crates/app/               Slint UI + main.rs; build.rs compiles ui/ and bundles translations/
crates/app/src/instance.rs  one window: a second start sends `show` over `$XDG_RUNTIME_DIR/<crate>.sock` and exits; the running one is raised. A verbatim copy of FastHello's (change it there, not here)
packaging/                .desktop, SVG icon, 256px PNG icon (the AppImage .DirIcon), metainfo (AppImage, Flatpak and CI validation)
appimage/build.sh         AppImage + .zsync (host libs, not bundled); CI: appimage.yml
flatpak/                  manifest, build.sh (vendors crates, builds outside the repo: `~/.cache/fastapiclient-flatpak`), new-signing-key.sh, signing-key.b64 (public half, after you run it); CI: flatpak.yml
docs/                     landing page (`site/index.html`, deployed with the Flatpak remote), `screenshots/`, FLATPAK-SIGNING.md, FLATHUB.md
README.md, BUILD.md       what users read / build, settings and details (keep both in step with behaviour)
dev/gen_po.py             writes the .po files from one table
crates/app/src/history.rs   per-request response history and in-flight Sends (`SendState`); limits come from `chain::CACHE_*`
crates/app/src/external.rs  "Open in editor": private temp file + `xdg-open`; only `<?xml` text is saved as `.xml`
scripts/ui-snapshot.sh    renders pages on a private Xvfb with canned data (crates/app/src/fixtures.rs, env FASTAPICLIENT_FIXTURES=empty|single|many, FASTAPICLIENT_PAGE=<n>) to target/ui-snapshots/
```

## Commands

```bash
cargo build --profile fast    # iteration build, no LTO
cargo build --release         # thin LTO
cargo test                    # unit tests
```

System deps: `libfontconfig-dev libxkbcommon-dev libxkbcommon-x11-dev libx11-dev libxcb1-dev`. No GL/Skia/femtovg.

## Code conventions: Editing code

- Use the Edit tool for code changes. Don't splice files with sed, awk, python or heredocs through Bash.
- After editing Rust, run `cargo fmt && cargo clippy -- -D warnings && cargo test`. Re-read the surrounding block to confirm no braces, lines or whole components (e.g. pages) were deleted.
- After changing dependencies (`Cargo.toml` or `Cargo.lock`), also run `cargo audit`: CI runs it and fails on known vulnerabilities (warnings such as "unmaintained" do not fail). Fix with `cargo update -p <crate>`.
- After any change, also run `cargo build --profile fast` so the binary is built and cached for the owner's manual testing.

## Architecture decisions (inherited from FastMoji, measured there)

- A `ScrollView` child without `x`/`y` is centred, which hides its first lines. To size a box around a wrapped `TextInput`, measure with a hidden `Text` of the same width.
- **Software renderer only** (`winit` + `software`, forced in `main.rs` and in `Cargo.toml` features with `default-features = false`): ~27 MB RSS versus ~108 MB with the GL renderer.
- No async runtime. Scans/work in threads, results handed to the UI thread with `slint::invoke_from_event_loop`.
- Never hold a `RefCell` borrow while calling something that makes Slint re-read a model.
- Keep dependencies few and light.
- Slint notes: a `VerticalLayout` inside a `ScrollView` needs `alignment: start`, or a short list spreads its rows over the window; read-only `TextInput` (one per block) makes text selectable; use `content-y` (not `viewport-y`); a callback named `close` shadows a builtin (use `dismiss`); `FocusScope.capture-key-pressed` intercepts keys before `LineEdit`; a wrapped read-only `TextInput` in a nested layout reports one line of height, so give it room with `min-height`, estimated from the available width (a fixed character count leaves a blank band under lines that still fit on one line); `Text` and `TextInput` have no `padding`, so put the space in the parent layout's `spacing` or `padding`; `MenuItem.shortcut` compiles only in a `MenuBar`, so a `ContextMenuArea` item names its shortcut in the title.
- Pane positions are preferences (`sidebar_width`, `request_split`), saved on close. Clamp only displayed sizes when the window shrinks. The app-local `divider.slint` uses `absolute-position + mouse-x/y` so moving the handle does not change the drag origin; TouchArea keeps the pointer until release. `dev/check-panes.py` checks both dividers and isolated restart persistence on private Xvfb. Snapshot pages `response-normal`, `response-find`, `response-notice` cover the compact header; `OUT` keeps separate screenshot matrices.

## Dialogs

- The code editors (request body, response, environments, contract source and field) are the shared one: `code-edit` and `code-edit-slint` from the FastCodeEdit repo (`../FastCodeEdit`; its README says how an app uses them, FastEdit's AGENTS.md says why the surface works as it does). Rust owns each text; Slint only draws the rows in view. `ui/code-edit.slint` is the framed field and `src/code_host.rs` binds it. It is a `git` + `tag` dependency (two entries in `crates/app/Cargo.toml`, one in `crates/core/Cargo.toml`, and the same tag in `flatpak/cargo-config.toml`: change them together). `.cargo/config.toml` in this folder (not in git: `.git/info/exclude`; CI never sees it) patches both crates to `../FastCodeEdit` for local work. A change there can break this app: build and test it. After a new tag run `cargo update -p code-edit -p code-edit-slint` with that file moved aside, so `Cargo.lock` names the git source.
- Each editor has a fixed slot (0 request body, 1 response, 2 environment, 3 contract source, 4 contract field). The screen's `text` property stays the app's copy: `CodeEditing.load` brings it in, and the person's edits come back through `CodeEditing.edits` / `edited-texts`. A screen that shows another request or environment calls `CodeEditing.reset(slot)`, or undo reaches into it.
- Source find is `Host::find`: it selects, outlines the other matches, and an empty needle ends the search. A find box built inside an `if` must focus itself in `init`; `changed` never fires for its first value, and the typing then lands in the editor. The bar is declared after the Source editor so it searches a loaded text.
- The editor keeps `\n` line breaks. `code_host.rs` gives an edited text its CRLF back, maps find offsets in CRLF texts and copies the loaded text.
- `{{variable}}` completion is the editor's own list: `code_host.rs` fills it for slot 0, and `editor::var_insert` swallows the `}}` that auto-closing already typed. `VarList` in `var-popup.slint` is only for the line edits.
- The software renderer treats `font-family: "monospace"` as a literal family name. `CodeEditing.monospace-family` resolves the generic family through Slint's shared Fontique collection. JSON/XML use an explicit Format button (`payload.rs`, `CodeEdit.format-body`). Formatting and syntax checks are `code_edit::format`, shared with FastEdit; `payload.rs` and `validation.rs` only add the `{{` and size rules. A no-op must not add an undo step. `dev/check-payload-editor.py` verifies keyboard behavior on private Xvfb.

- Request validation, manual formatting and automatic response beautification use `http::AUTO_TEXT_LIMIT` and `small_text` (64 KiB of UTF-8, inclusive); formatted output must fit too. Raw data responses never format or decode text. Manual Beautified processes the captured response (1 MiB capture, 4 MiB output guard). `highlight::response` resets the current cache and applies `auto_beautify`; `response-view(true)` reapplies the preference with automatic limits, `false` applies the toolbar choice. `highlight.rs` formats on its worker, caches the result, and rejects stale results on Raw, request changes and new responses. Colors are the editor's, which parses only the lines in view.

- Clear responses through `highlight::clear_response` when changing requests or starting Send. It invalidates worker results synchronously; a Slint `changed has-response` handler runs too late to reject an already queued publication. `response_tests.rs` holds publications to verify these races without X11.

- Errors the user must see never go only to stderr (a desktop launch has no terminal): `store::load_all` returns unreadable files (left in place, `load-error` banner) and invalid ones moved to `.bad` (`moved-files` banner); failed "Open in editor" and preference saves have banners too (`open-error`, `settings-error`); settings that cannot load safely open the small `StartupError` window. Snapshot pages: `load-error`, `app-error`, `startup-error`. A values-free export also blanks headers, query parameters and form fields whose name contains auth/cookie/token/secret/password/key (`exchange.rs`).
- Confirmations that delete (prompt kinds 1, 4, 7 and the operation step) use `DangerButton`, so `check-creation.py` confirms with Return, not `click_primary`. Only the open, settings and docs error banners can be dismissed. Snapshot page: `delete-confirm`.
- Cancel replaces Send in place, so it ignores clicks for 500 ms (a double click on Send must not cancel). A `ScrollView` whose content width is its `visible-width` cannot add a sibling conditionally on that content's height (binding loop): hide it with `visible` instead (`Reasons` in `main.slint`).
- Dialogs (About) are in-window overlays (`component About` as the last child of `Main`), not second windows: closing Main always ends the app and `scripts/ui-snapshot.sh` can capture them (`FASTAPICLIENT_PAGE=about`). Its version comes from `CARGO_PKG_VERSION`, the Website button opens `CARGO_PKG_REPOSITORY` with `xdg-open`.

- A file body (`Body::File`) is never imported (Insomnia or our own export, `without_file_bodies` in `exchange.rs`): a shared collection must not point Send at a local file. The Send worker confirms the resolved path and host before every upload, including dependencies, through `sending::Dialogs` (Prompt kind 8). Snapshot page: `sendfile`.
- `$prompt` uses Prompt kind 9, the same reply-channel bridge, and `chain::prepare_interactive`'s per-Send answer map keyed by the parsed tuple. Never evaluate prompts outside Send or recursively expand answers. Selection/window changes bump generation and cancel pending replies; `Error::Cancelled` stays out of failure messages, including dependency errors. No application/model borrow may cross a dialog wait. Snapshot page: `prompt`.
- Keep accepted `$prompt` answers in `Dialogs` memory keyed by project id and label (never offer one project's answer to another) and use them as the next displayed value for that question; fall back to the declared default. Do not save them to project files, and do not remember cancelled replies.
- Request filtering uses `Workspace::filtered_tree` in both refresh and keyboard navigation. Refresh with `reload: false` preserves edits and selection; clear the transient filter on project changes. Snapshot pages: `filter`, `filter-none`.
- Request/folder creation uses Prompt kinds 10/11 via `ask-create`, shared by sidebar buttons and folder menus. Call Rust creation callbacks only after confirmation; trim/reject blank names before `flush` so dismissal cannot create an item or disturb edits. Rename/F2 uses kind 0 independently. Snapshot pages: `new-folder`, `new-request`, `folder-menu`; `dev/check-creation.py` checks real interactions with temporary projects on private Xvfb.
- Keep Prompt, EnvEditor and Transfer backdrop TouchAreas inside their FocusScopes; a sibling scope intercepts outside clicks when an input has focus. `dev/check-dialogs.py` checks the focused environment editor and both transfer modes on private Xvfb.
- MenuCard (Preferences/Manage) and About must keep both the card and backdrop inside their Escape FocusScope so key events bubble from controls. The Appearance popup consumes the first Escape; the next closes Preferences. `dev/check-dialogs.py` covers this and Tab → Escape in About/Manage.
- Let row popups close automatically: explicit closure can pass the release to the new prompt's backdrop. Prompt's input refocuses once after init because popup closure restores the old focus.

## OpenAPI workspace

- The Remote choice is session memory keyed by project and the operation's server list (`server_group`): never carry it, custom URLs included, to operations declaring other servers.
- **Try draft** loads a single-case temporary project outside `Workspace`, with a distinct request key and response cache. Keep its editor values on the temporary project in `flush` and tear it down before reloading the normal editor. Remote choices made during draft testing are temporary. Authorize tokens are in memory under the real project ID and normalized remote, including the base path. Apply them only to the interactive case, scope its HTTP redirects to that remote, and keep runtime overrides out of persisted cases and the applied dependency cache.
- An open operation is `Workspace::operation()` while `sel` is the project itself (`selected-kind` 3). `current` and `delete` refuse in that state; any new action keyed on `sel.kind() == Project` must check `operation()` first, or it acts on the whole project.
- Contract edits go only to `openapi_draft` (`core/contract.rs`); `apply` is the one writer of `openapi`. Bindings stay JSON pointers: structured renames/removals under `/paths/` are recorded in `openapi_moves` and rewritten on Apply, and Source edits are matched by method and route shape or confirmed as orphans (prompt kind 13).
- Apply and export accept supported OpenAPI 3.0/3.1 contracts even when validation findings remain; syntax errors and unsupported versions block them. Export also requires the draft to be applied.
- Use the Problems tab to review Design findings. Source also has a resizable findings dock. `source_findings_height` is a preferred pixel height saved with pane settings. Clamp only displayed geometry when the window shrinks, keep 140 px for the Source editor when space allows, and omit the dock and divider when there are no findings.
- Source edits the path item when an operation or bound case is selected. The contract root shows the complete source. Keep slot 3's projection separate from the complete draft, keep the active span while it contains syntax errors, and reset undo when loading another scope. Validate and persist the complete draft. Source diagnostics use document offsets, so translate jumps inside the span and open the contract root for jumps outside it.
- `contract_view.rs` only marks the project dirty while typing; never route draft edits through `flush`'s changed branch, which would cancel Sends. Keep the current contract tab when switching operation rows in the same project. Case, folder and project selections return to view 0. Keep the operation's draft identity separate from Design's field pointer. Scope Problems before the display cap and use the complete report for Apply and the Source dock. Source uses undo slot 3. Export refusals are transfer messages 25 (draft) and 26 (unsupported version). Snapshot pages: `design`, `source`, `source-syntax`, `source-errors`, `reconcile`, `docs-draft`.
- The operation page (`OperationPage` in `contract.slint`, rows from `operation_page.rs`) shows when `active-section == 2 && endpoint-kind == 1 && !all-fields`; the document tabs, `Up` and the breadcrumb are for everything else. Its callbacks (`page-*`) name the node they edit by pointer and refresh with `show_node`, never `go`: nothing on the page navigates. `publish_page` updates rows in place (`sync`) so the field being typed in keeps focus and caret; a response row holds its own media model, which never compares equal, so responses are compared field by field. Optional operation fields (`summary`, `tags`, ...) are removed when emptied (`operation_field`). The inline schema/example editor is slot 4 under the row named by `open-owner`; it closes when rows move (`page-remove`, a status rename). The outline anchors by pointer: `Anchored` rows report `absolute-position.y` when `jump-token` changes. The DraftBar is always present in Design (`draft-bar-shown`): it appearing on the first edit shifted the page under the cursor. Removing the operation asks first (prompt kind 15 through `ContractState.ask-remove`; Confirm calls `remove-node`). "Edit every field" is in the DraftBar and its state is `ContractState.all-fields`. Media-type and response-status names commit on Enter or focus-out, since half a name is not valid. The inline editor switches between Schema and Example itself: a parameter row has no room for both buttons. Snapshot pages: `design`, `design-schema`, `design-project`, `design-remove`; `dev/check-design.py` drives typing, the outline (and its end-of-page highlight), Add response, the schema/example editor and the remove prompt on private Xvfb (OCR for targets; give a freshly opened prompt a moment before Return).
- `openapi::readiness` is the one judge of a case: Send, the import counts and the Try banner use it. Never evaluate `$prompt`/`$response` there. A new `Reason` needs a code in `show_readiness` and `Tr.case-reason`. Compute it only for the selected case.
- `Request::openapi_path_values` holds non-empty values only; an absent one falls back to the environment. Rows live in `Tables[3]` and follow `openapi_path_parameters` (also on cases unbound by Apply, which still send with them). Snapshot page: `try`.
- `core/bind.rs` is the one way between loose requests and the contract (attach, promote, delete operation; `new_contract` starts an empty one). Never copy a value, credential, example or server into the contract. The review dialog (`step.slint`, `step_view.rs`) runs the change on a clone, so it cannot disagree with Confirm. Confirm invalidates the project's responses like a delete, since positions move. Snapshot pages: `unbound`, `attach`, `promote`, `delete-operation`.
- The contract validator cannot read integers beyond 64 bits: `contract::modest` rounds them in the copy it validates only.
- Descriptions are Markdown from an untrusted contract: `openapi_html::markdown` escapes raw HTML, drops images and filters link schemes. The app uses Slint `StyledText`, which rejects headings, tables and images, so those show as source; `on_open_link` opens only http(s).
- `openapi::body_sample` is contract text going into a template field: no `{{`, within `AUTO_TEXT_LIMIT`, and its schema walk is bounded by a budget, not only depth. `case()` stays body-free (Apply and attach build it for comparison); `import`, `add_case` and the Body tab call `fill_body`. Server defaults with braces are not substituted, a server URL holding `{{` is dropped and a route holding it blocks Send. Snapshot page: `fill-body`.
- Docs view (`main.slint`, `selected-kind == 3`): every `MarkdownContent` there is `DocMd` (page text size, no padding, its own copy buttons). The clipboard has no Slint API, so `CopyButton` and `DocMd` copy through a hidden read-only `TextInput` (`select-all()` + `copy()`); checked with `xclip -o` on a private Xvfb. Status codes and methods are `TonePill`; `Family.status-color` picks the class color (non-numeric keys like `default` stay muted). `FilterBar.counts`/`count-tones` draw the Problems chip, so the label no longer carries "({})". The shared media type is `operation-media-shared` (`openapi_docs_view::shared_media`); `DocServer.usable` is `openapi::remote_url(url).is_some()`, so "Use as remote" never offers a templated URL. Folded sections (`fold-*`) reopen whenever another operation is shown. The docs use the full width of the pane (no 720 px cap): every `DocMd` and row takes `docs-scroll.visible-width` minus its fixed columns.
- A wrapped `StyledText` sized only by its layout is measured as fewer lines than it draws, so the next block overlaps it (seen as the Parameters header over the description). Slint measures a wrapped text's height at the width its layout proposes, which can be wider than the one it is given. So every wrapping text in `mdview.slint` (FastMarkdown: paragraphs, list items, table cells, code, headings, raw source) has an explicit `width` from `BlockView.inner`, itself from `column-width` (now `width - padding`); `preferred-width` and `horizontal-stretch` are not enough. Table columns work like `table-layout: auto`: hidden probe layouts (one per column) report the longest cell on one line (`preferred-width`) and the longest word (`min-width`), and `text-width(k)` shares the row from those. Past 6 columns or 100 rows no probe is built and Rust's `table_widths` shares are used. A probe layout must be `width: 20000px` inside a clipped 0×0 holder: laid out at width 0 it wraps every word onto its own line and the page's scroll extent grows by screens (the Docs view then scrolls into blank space). Test scrolling to the very end of a long operation. The server row measures its description with a hidden `StyledText` the same way (`ViewBlock.plain` is empty for paragraphs; use `text`).
- `GhostButton` is quiet (no frame) until hovered. Give `framed: true` to an action that is the point of its row (Authorize, Use as remote, Show all, the response toolbar); keep state (`Current remote`) frameless with a check icon. `Disclosure` has a faint resting tint for the same reason. Test with a long real description (many wrapped lines with inline code), not short sample text; the `openapi-docs` fixture has one.
- `PLAN_OPENAPI_UX.md` remaining: form-data and URL-encoded bodies and security filled from the contract, tailored Design forms.
- Never pipe `scripts/ui-snapshot.sh` into `head`/`grep -m`: a killed script leaves Xvfb `:99` and the app running, and later snapshots capture that stale window.

## Translations

- UI strings use `@tr()`; strings built in Rust go through the `Tr` global in `ui/main.slint`. Never `format!` user-visible text in Rust.
- `.po` files are generated by `dev/gen_po.py` (edit its table, run it, commit both). Slint's gettext context is the component name (`Main`, `Tr`). A new `@tr` string needs an entry in every language. A string with a count needs its own singular string for `n == 1` ("1 connection", not "1 connections"), with its own entry.
- Language = `settings.language` (`""` = system locale).
- Appearance = `settings.theme` (`""` = follow the system, `"light"`, `"dark"`; saved as soon as it changes, like `language`; window size and selection are saved when the window closes). The Appearance box sets `Palette.color-scheme` in the `.slint` (`unknown` hands it back to the desktop). `THEMES` and `theme_index` in `crates/app/src/main.rs` keep the order of that list, and a test checks they agree. `Family.dark` reads the drawn background, so it stays right in every state.

## Conventions

- Rust 2024, `rustfmt` max_width 120, clippy `-D warnings`. Comments explain *why*, not what.
- Settings are serde TOML with `#[serde(default)]`; add a unit test for each new option so old files keep loading.
- `files::read_or_backup` returns an error if preserving the original fails; startup must stop before saving defaults. Import opens with Linux `O_NONBLOCK` before checking for a regular file, then bounds the actual read, so a named pipe cannot block during open.
- Settings path: `$XDG_DATA_HOME/FastApiClient/settings.toml`.
- Update `README.md` when behaviour changes, and this file when you learn something non-obvious.

## Testing

- Project writes use `save(ui, app, index)` and a dirty-ID set; `flush` retries failed writes even when editor values are unchanged. Keep failed projects pending across selection changes and block normal close on outstanding failures. `app_tests::save_recovery` injects failures without touching user files. Snapshot: `save-error`.
- `Responses` compares a saved project snapshot before lookup, so environment/definition changes and late results cannot cross contexts. Non-JSON, unsuccessful or truncated refreshes remove old values. Do not bypass this through direct cache insertion.
- Keep serde_json's `arbitrary_precision` feature enabled in core: environments, project files and cached response IDs must preserve large integers and decimal digits. Do not convert numeric substitutions through `f64`.
- Normalize environment names through `Project::normalize_environments` in every external reader, preserving the active entry before changing names. Empty `active_env` always means no values. Header names resolve before inheritance chooses winners; only winning values may evaluate prompts or register response dependencies, and resolved names must never expand recursively.
- Give every app Send a `Responses::for_send` handle using its captured generation; pass that handle through dependencies and the final response store. Its generation checks share the cache mutation lock, so cancelled workers cannot erase or replace newer cached values for the same unchanged project.
- Keep an `http::CancelHandle` per app Send and pass it through dependency preparation and the final HTTP call. `ureq::Agent::shutdown` interrupts blocked socket I/O; cancellation must also invalidate the Send generation so late responses cannot publish.
- Use `Responses::invalidate` before manual HTTP refreshes too: a network error supplies no response to `store`. Resolve header names before any case-insensitive merge, since template variable names are case-sensitive. File bodies, like imports, must open with `O_NONBLOCK` and reject nonregular files before reading.
- Environment changes call `reset_send` without reloading request editor values; this rejects late HTTP/highlight publications and cancels pending prompts. No-op environment selections/value saves keep the generation. Insomnia GLOBAL_HEADERS convert template keys while preserving variable-name case; raw template keys must not merge case-insensitively.
- HTTPS must trust the system certificate store (`agent_config` uses `RootCerts::PlatformVerifier`); never offer to disable verification.
- Keep ureq redirects disabled: its Authorization policy leaves custom API-key headers exposed. `http::redirect_target` restricts manual redirects to the original origin, including effective port; unsafe redirects and body-preserving 307/308 stay visible. Keep the total timeout and redirect count bounded. Header-name dependencies must resolve before values/auth/body; `chain::Preparation` shares freshness across stages and dependencies, so zero-expiry responses are fetched once per Send while newly discovered expired responses still refresh.
- Drop automatically replaced Content-Length/multipart Content-Type before evaluating values. Response cache data stays as validated JSON bytes with serialized project snapshots, bounded globally to 32 MiB and 256 responses; parse on lookup outside the cache lock. Eviction of a freshly fetched dependency must return `Error::CacheLimit`, never refetch indefinitely. Cancel Sends before `Responses::remove_project` on successful deletion. Native imports reject missing/null payloads but retain defaults for an explicit empty project. Snapshot: `cache-limit`.
- Insomnia compares effective `GLOBAL_HEADERS` across environments before promoting them; reject differences instead of sharing one environment's credentials. Shared `{{token}}` templates are supported. Retain original media types unless explicitly overridden; multipart boundaries are generated. Snapshot: `import-headers`.
- `Environment.source` keeps the editor text only when it has comments; `text()` ignores it once it no longer matches `values`, and a values-free export must clear it (it repeats the secrets). `model::json_without_comments` is the one comment masker.
- The response history holds each request's latest outcome, success or error. A `Cancelled` Send whose project cache epoch moved becomes `Error::ProjectChanged` and is shown; a dismissed prompt stays silent. Create, duplicate and rename move no existing request, so they only drop `$response` values (`forget_response_values`); delete and environment changes still clear history and Sends. Snapshot: `send-stopped`.
- `insomnia::import_counting` also returns how many logins import as "None"; keep `dropped_login` in step with `auth()`. Snapshot: `import-auth`.
- A question that is withdrawn or never shown because the view moved on is `Error::NeedsInput`, shown on that request (snapshot `needs-input`); `chain` passes it through unwrapped. The file-upload prompt sets `enter-confirms: false`. `transfer::prepare` resets `transfer-include`: any `Main` property bound into a dialog outlives it. Editor undo is cleared from Rust whenever a node or environment loads (`invoke_reset`), as an equal text would keep it.- `ci.yml` is also a `workflow_call` that both release workflows run on tags. `appimage.yml` pins `appimagetool` and the type2 runtime (`APPIMAGE_RUNTIME`) by release and SHA-256: bump each URL with its checksum. A comment-only environment save must not call `env_op`.
- Validation uses the shared 64 KiB limit before parsing. Response XML preserves leaf whitespace and skips mixed content, CDATA and `xml:space="preserve"`. Snapshots: `validation-limit`, `response-xml`.

- `cargo test`. Manual harnesses (if any) go in `dev/`, must never capture the whole screen, and must never click or type at hard-coded coordinates.
- Never `pkill -f` with a pattern that appears in your own command line; kill by PID.

### Verifying UI changes

- Slint `visible: false` still takes layout space. Instantiate body content conditionally so a hidden `CodeEdit` cannot shrink form tables.

- After any Slint UI change, run `scripts/ui-snapshot.sh <page>` and read the PNGs (empty, single, many) before saying the change is done. It uses a private Xvfb and canned data, so it never reads or changes the real system.
- Specifically check: rows don't stretch when a list has 1 item, badges and buttons are right-aligned, icons are sharp, items with no icon get a placeholder so headers stay aligned, vertical gaps between rows of one kind are even, counts read right at 1 ("1 items"), a name already in a header is not repeated in every row under it, text is selectable as a block, and empty or error states (e.g. "nothing found") don't throw errors.
- Controls in a row are the same height (32 px); tabs, search boxes and dialog cards use the kit's components (`TabBar`, `SearchBox`, the card in FastHello's `docs/UI-STYLE.md`).
- If you can't launch it (e.g. the flow needs pkexec or a live X11 session), say so explicitly and list what I should test manually.

## GitHub flow and releases

Work on branches, PRs to `master`. CI: `ci.yml` (fmt, clippy, tests, MSRV, metainfo/desktop validation), `appimage.yml` (AppImage on every push/PR; on a `v*` tag it attaches to the release), `flatpak.yml` (bundle on every push/PR; on a `v*` tag it also publishes the signed remote and the landing page to GitHub Pages, then attaches the bundle), `virustotal.yml` (scans the AppImage and the Flatpak after their workflows; needs the `VIRUSTOTAL_API_KEY` secret). `RELEASING.md` has the one-time setup and the steps. Never commit or push on the owner's behalf.

Release gotchas (each one broke a first release):

- Bump the version in `Cargo.toml`, then run `cargo check` and commit `Cargo.lock`: CI uses `--locked`, so a stale lock fails every job.
- The metainfo needs a `<release version="X">` for the tag, or `flatpak.yml` fails.
- `appimagetool` builds `.DirIcon` from a PNG at the AppDir root, not from the SVG. Regenerate `packaging/io.github.evandro777.FastApiClient.png` when the SVG changes: `convert -background none -density 384 packaging/io.github.evandro777.FastApiClient.svg -resize 256x256 packaging/io.github.evandro777.FastApiClient.png`.
- The first tag needs the one-time setup in `RELEASING.md`: the signing key and its secret, Pages, and the `v*` tag rule on the `github-pages` environment.

## Flatpak

App id `io.github.evandro777.FastApiClient`; `flatpak/build.sh --devel` installs `...FastApiClient.Devel` next to a release. Needs `flatpak-builder` and `org.freedesktop.Sdk//26.08` + `org.freedesktop.Sdk.Extension.rust-stable//26.08`. The runtime version `26.08` appears in five places (the manifest, the container image tag, the rust-stable install and its `GITHUB_PATH` line in `flatpak.yml`, and the header of `flatpak/build.sh`): bump them together.

- Auto-update = our own signed OSTree remote on GitHub Pages (`flatpak.yml`: `bundle` → `pages` → `release`), deployed on `v*` tags only. Every deploy replaces the whole site, so never deploy Pages from another trigger. The public key is `flatpak/signing-key.b64` (base64 of the binary export, made by `flatpak/new-signing-key.sh`; the template ships none); the private half is the secret `FLATPAK_GPG_PRIVATE_KEY`. See `docs/FLATPAK-SIGNING.md`.
- Keep `finish-args` minimal (the manifest says how for X11-only apps and trays). The build vendors crates (`cargo vendor`), so `flatpak/vendor` must not be in the manifest's `skip:`.
- Patterns to copy when an app needs them (FastClipboard has each one working): inside the sandbox `FLATPAK_ID` is set. A single-instance Unix socket must live in `$XDG_RUNTIME_DIR/app/$FLATPAK_ID/`, the only directory shared between `flatpak run`s. A ksni tray needs `.disable_dbus_name(true)` there. Start at login must go through the Background portal (`org.freedesktop.portal.Background.RequestBackground`, blocking, so from a thread), not a file in `~/.config`. A host command (for example `tesseract`) is reachable only through `flatpak-spawn --host`, which needs the user's own opt-in `flatpak override --talk-name=org.freedesktop.Flatpak`: never put that in the manifest.
- **Flathub policy:** manifests must NOT contain AI-generated content and AI must not open the submission PR. Do not write a Flathub manifest or submission text for the owner; `docs/FLATHUB.md` explains the process.

## Open items

- OAuth 2.0 auth cannot be edited yet (imported settings are kept as they are).
- Folders in the tree cannot be collapsed (so no chevrons).
- Key/value table cells and checkboxes are std `LineEdit`/`CheckBox`, so they cannot be made borderless or recoloured; doing that means replacing `VarLineEdit`'s field with a custom one.
- Find matches and text selection in the response panel use the accent colour (std `TextEdit` offers no property).
- The family kit is v15. `controls.slint` still differs in FastClock and FastEdit: reconcile before copying it across.
- The Flatpak asks for `--share=network` and `--filesystem=home` (typed paths); Flathub would likely want the second one dropped.

