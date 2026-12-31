# <img src="packaging/io.github.evandro777.FastApiClient.svg" width="36" height="36" alt=""> FastApiClient

[![CI](https://github.com/evandro777/FastApiClient/actions/workflows/ci.yml/badge.svg)](https://github.com/evandro777/FastApiClient/actions/workflows/ci.yml)
[![Flatpak](https://github.com/evandro777/FastApiClient/actions/workflows/flatpak.yml/badge.svg)](https://github.com/evandro777/FastApiClient/actions/workflows/flatpak.yml)
[![AppImage](https://github.com/evandro777/FastApiClient/actions/workflows/appimage.yml/badge.svg)](https://github.com/evandro777/FastApiClient/actions/workflows/appimage.yml)
[![VirusTotal](https://github.com/evandro777/FastApiClient/actions/workflows/virustotal.yml/badge.svg)](https://github.com/evandro777/FastApiClient/actions/workflows/virustotal.yml)
[![made-for-linux](https://img.shields.io/badge/Linux-1f425f?logo=linux)](https://www.linux.org/)
[![License: GPL-3.0](https://img.shields.io/badge/license-GPL--3.0-orange)](https://opensource.org/licenses/GPL-3.0)

A light and fast REST API client for Linux, built with Rust + [Slint](https://slint.dev) (software renderer, no GL). Projects, folders, environments, variables and request chaining, with your data kept in plain JSON files.

![FastApiClient](docs/screenshots/main.png)

Landing page: <https://evandro777.github.io/FastApiClient/> (published by the Flatpak workflow on the first tag).

## Features

To import OpenAPI files or create contracts, enable **OpenAPI mode (experimental)** in **Preferences**. Existing OpenAPI projects remain accessible.

- **Build and organize requests.** Create projects and nested folders, then add requests with a method, URL, query parameters, headers, authentication and a body. Select a request to duplicate it from its row action. Shared headers and authentication can be set for a project or folder.
- **Reuse values.** Define variables in environments and use them across requests. Preview a resolved URL before sending; it includes enabled query parameters and uses cached response values when available. Requests can use dates, ask for input while sending, or take values from another request's JSON response, which supports common token and dependent-request workflows (see [Variables and functions](#variables-and-functions)).
- **Edit and inspect data.** Edit JSON and XML with syntax colors, validation and formatting. Choose 2 or 4 spaces for editor indentation and request formatting. Press Ctrl+/ (or use the right-click menu) to comment or uncomment lines in JSON bodies and environments. View responses as received or in a formatted view, inspect response headers and the request that was sent, and search or copy response text. Recent responses remain available as you move between requests during the session.
- **HTTPS.** In the AppImage and in builds of your own, certificates are checked against the system's certificate authorities, so a company or `mkcert` authority installed there works. The Flatpak does not see authorities you installed: see [Flatpak and your own certificate authority](#flatpak-and-your-own-certificate-authority).
- **Import and export.** Import projects from FastApiClient files, Insomnia v5 exports, or local OpenAPI 3.0/3.1 JSON and YAML files. OpenAPI imports retain the source document and create one request (a case) per operation. The sidebar lists operations by tag with their cases beneath, and other requests under **Unbound requests**. Selecting an operation shows its documentation and offers **New case**; the header offers **Preview docs** and **Export docs**. A case takes its method and route from the operation and keeps its own base address, path values, query, headers, body and auth. It shows **Ready**, **Needs values** or **Cannot send yet**, with the reasons; credentials come from the case or the session's **Authorize** control. A new case with a JSON request body starts with the contract's example, or else with empty values shaped like its schema (XML only from a text example); review it before sending. A case with no body offers **Fill from contract** in its Body tab. A sample over 64 KiB or containing `{{` is left out. Parameters shared through `$ref` inside the document are read, and server variables take their defaults (choose **Remote** for a different base address). Cases imported before this stay as they were; **New case** makes an up-to-date one. An unbound request can be moved in with **Attach to operation…** or **Add to contract…** (**Add request to a contract…** in the project's ⋯ menu when there is no contract yet). Only names are written to the contract, never values, credentials or the server. **Delete operation…** keeps its cases as unbound requests or deletes them. Each of these shows a review first, and none works while a draft is unapplied or the contract has errors. Export the contract as OpenAPI JSON or YAML (an untouched document in its original format is saved as imported). **Design** and **Source** edit the whole contract: Design walks it field by field (API info, servers, operations, paths, components, security), Source edits the JSON or YAML text. Both change one draft, saved automatically, even while it is invalid; **Apply** commits any parseable OpenAPI 3.0/3.1 draft, even if validation findings remain, and **Discard draft** drops it. Syntax errors and unsupported versions prevent Apply. **Problems** groups validation findings by path with separate error and warning counts. Editing in Design rewrites the draft text, which drops YAML comments and your key order. Cases follow a renamed route; if an operation with cases is gone, Apply asks before leaving them unbound. Export requires the draft to be applied and the contract to use a supported version; validation findings do not block it. **Preview docs** marks a draft as one. **Project details** (the row above the tree, also in the project's ⋯ menu) opens the API info and the project's shared headers and auth. Export an OpenAPI project as a self-contained HTML reference and open it in a browser. The HTML groups operations by tag in expandable rows, shows compact parameter descriptions, request bodies and response examples, highlights JSON, lets you hide navigation, and works offline and does not run document scripts or load external references. Expand the details you need before printing. Contract examples and extensions are included, so review them before sharing. To design an API from scratch, choose **Add OpenAPI contract** in the project's ⋯ menu. The API and operation descriptions are Markdown: raw HTML shows as text, images are not loaded and only web, mail and in-page links are links in the HTML (in the app, only web links open). In the app, Markdown headings, tables, lists, highlighted code and safe web links render inline. The preview supports callouts with custom titles and underlined text with `<ins>`. Images show their alt text.
- **Read operation documentation.** The OpenAPI Docs tab lays out parameters, request bodies, response codes, security requirements and servers separately; click a section title to fold it. Response codes are colored by class (2xx, 3xx, 4xx, 5xx), and a media type shared by every response is named once. **Examples** and **Schema** open under their row; code blocks and the route have a copy button. **Authorize** in Security opens the token box, and **Use as remote** in Servers picks that server as the remote. **Delete operation…** is at the bottom. The **Problems** tab shows its count as a chip: red with errors, amber with only warnings.
- **Linux desktop app.** English and Portuguese interface, light and dark themes, and a resizable one-window layout.

Imports accept files up to 16 MiB. FastApiClient project exports use the same limit so the files can be imported again.

## Variables and functions

Write `{{ ... }}` in the URL, query parameters, headers, authentication fields, body or body file path. Typing `{{` suggests variables and functions; in a single-line field, Ctrl+Space lists them all. **Preview URL** shows the resolved URL without sending anything, so prompts and responses not fetched yet stay unresolved there. On Send, an expression that cannot be resolved is sent as written and listed under **Undefined variables**.

### Environment variables

An environment is a JSON object. Choose the active one per project:

```jsonc
{
  "host": "api.example.com",  // comments are allowed
  "user": { "id": 42 },
  "ids": [10, 20]
}
```

`https://{{host}}/users/{{user.id}}` becomes `https://api.example.com/users/42`, and `{{ids.1}}` is `20`. A variable's value is inserted as it is: expressions inside it are not resolved again.

### Dates

| Expression | Example result |
| --- | --- |
| `{{ $date }}` | `2026-03-31T10:30:00-03:00` |
| `{{ $date \| unix }}` | `1774963800` |
| `{{ $date \| format('%d/%m/%Y %H:%M') }}` | `31/03/2026 10:30` |
| `{{ $date \| add('-60 days') }}` | `2026-01-30T10:30:00-03:00` |
| `{{ $date \| add('-1 month') \| format('%Y-%m-%d') }}` | `2026-02-28` |

The time is your local time. `add` takes seconds, minutes, hours, days, weeks, months or years, and can be repeated. `unix` or `format` must come last. Format codes are the [`strftime` ones](https://docs.rs/chrono/latest/chrono/format/strftime/index.html); a mask cannot contain `|`. A URL path takes the text as it is, so keep `/` and spaces for query parameters, headers or the body.

### Prompt: ask while sending

```text
{{ $prompt('Label', 'Description', 'Default value') }}
```

Send opens a dialog and inserts your answer. Only the label is required, and all three are quoted text. The same expression used several times in one Send is asked once. The next Send in the same project suggests your last answer for that label; answers are kept only until you close the app. Cancel stops the Send. Example: `https://{{host}}/orders/{{ $prompt('Order id') }}`.

### Chaining: use another request's response

```text
{{ $response('Request name', '$.path', max_age) }}
```

For a login flow, create a request named `Login` that returns:

```json
{ "access_token": "abc123", "expires_in": 3600 }
```

Then set another request's **Bearer** token to:

```text
{{ $response('Login', '$.access_token', '$.expires_in') }}
```

Sending that request sends `Login` first if there is no usable response, then uses the token.

- The path reads the JSON body: `$.data.id`, `$.items[0].name`, or `$` for the whole body. Wildcards and filters are not supported.
- `max_age` is optional. It is a number of seconds (`'300'`), a path in the same response (`'$.expires_in'`) or an environment variable holding the seconds (`'token_ttl'`). `'0'`, or a value that cannot be read, fetches again on every Send. Without it, the response is reused for as long as it is kept.
- Responses are kept in memory only. Editing the project, changing the environment or closing the app discards them.
- `Login` must answer with a 2xx status and a JSON body up to 1 MiB.
- A dependency can depend on another, up to 4 levels; loops are reported.
- The name must match exactly. If two requests share it, top-level requests win over those in folders, so keep names unique.

### Shared headers and authentication

Headers and authentication set on a project or folder apply to the requests inside it. The closest level wins: request, then folder, then project. An `Authorization` header written by hand wins over the **Auth** tab.

## Install

### Flatpak

#### Install from file (no updates)

A `.flatpak` file downloaded from Releases is a one-off install (will not auto update). To get automatic updates, go to [Install with automatic updates](<#Install with automatic updates>).

Download `FastApiClient-<version>-x86_64.flatpak` from [Releases](https://github.com/evandro777/FastApiClient/releases), then execute:

```bash
flatpak install --user ~/Downloads/FastApiClient-<version>-x86_64.flatpak
```

#### Install with automatic updates

This app is not in Flathub yet. You need to add this repository as a remote. Every release is also published as a Flatpak remote, so `flatpak update` (or your software centre) keeps the app updated.

```bash
flatpak remote-add --system --if-not-exists fastapiclient https://evandro777.github.io/FastApiClient/fastapiclient.flatpakrepo
flatpak install --system fastapiclient io.github.evandro777.FastApiClient
```

The Flatpak has network access (to send requests) and access to your home folder (so a typed file path, for a file body or an import or export, opens as it does in the AppImage). Tighten it with `flatpak override --user --nofilesystem=home io.github.evandro777.FastApiClient`; then use **Browse…**, which goes through the file portal.

#### Flatpak and your own certificate authority

The sandbox has only the public authorities of its runtime. To add yours (installed on a Debian, Ubuntu or Mint host), copy the host's list, which includes it, into the app's own folder (readable even without home access) and point the app at the copy:

```bash
mkdir -p ~/.var/app/io.github.evandro777.FastApiClient
cp /etc/ssl/certs/ca-certificates.crt ~/.var/app/io.github.evandro777.FastApiClient/ca.pem
flatpak override --user --env=SSL_CERT_FILE="$HOME/.var/app/io.github.evandro777.FastApiClient/ca.pem" io.github.evandro777.FastApiClient
```

The copy replaces the runtime's list and does not update itself: copy it again when your authorities change. To go back, run `flatpak override --user --unset-env=SSL_CERT_FILE io.github.evandro777.FastApiClient`. If the file is missing or empty, every HTTPS request fails with "No CA certificates were loaded".

**`--system` vs `--user` matters for updates.** Linux Mint's Update Manager (and probably other software centres) only looks at *system-wide* Flatpaks; With `--user`, update by hand: `flatpak update --user`.

The remote is GPG-signed (system-wide installs refuse unsigned remotes), but the key lives in this same repository. It needs the Flathub remote for the runtime (`flatpak remote-add --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo`, with `--system` or `--user` to match).

### AppImage (with delta updates)

Download `FastApiClient-<version>-x86_64.AppImage` from [Releases](https://github.com/evandro777/FastApiClient/releases), then execute:

```bash
sudo chmod +x ~/Downloads/FastApiClient-<version>-x86_64.AppImage
~/Downloads/FastApiClient-<version>-x86_64.AppImage
```

It uses the fontconfig, xkbcommon and X11 libraries already on your system.

The AppImage does not update itself, but it has update information built in, so a tool such as [AppImageUpdate](https://github.com/AppImageCommunity/AppImageUpdate) (`appimageupdatetool FastApiClient-*.AppImage`), [Gear Lever](https://github.com/mijorus/gearlever) or [AppManager](https://github.com/kem-a/AppManager) downloads only the changed parts of the next release.

## Build & Configurations

[Build and configurations information](BUILD.md)

## Contributing and releases

See [`CONTRIBUTING.md`](CONTRIBUTING.md) to build, test and send a change, and [`RELEASING.md`](RELEASING.md) for how a release is cut. CI (format, clippy, tests, MSRV, packaging checks, and the AppImage and Flatpak builds) runs on every pull request.

## License

GPL-3.0-or-later. See [`LICENSE`](LICENSE).

OpenAPI drafts are checked for 3.0/3.1 structure and a small Spectral-inspired set of rules: API contact details, operation IDs, descriptions, success responses, and media examples. Findings remain visible after Apply; only syntax errors and unsupported versions block it. Exports require the draft to be applied and the contract to use a supported version; validation findings do not block export. Validation does not fetch external references.

Use **Problems** to review findings while working in Design. Source also shows validation findings in a resizable dock below the editor. Drag the divider, use the arrow keys after focusing it, or double-click it to restore the default height. The preferred height is saved with the other pane sizes. Opening an endpoint from Project details shows **Docs**. Switching between endpoints keeps the current tab. Docs shows the draft: a block the draft changed is marked **Changed**, a new one **New** and one it removed **Removed**, and the bar above says the marked blocks are not applied yet (**Try** and **Export docs** still use the applied contract). Use the pencil next to the summary to edit the operation details in a dialog with a larger description field. The pencils for the method and route, parameters, request body and responses open their editors in place. **Done** keeps that block’s changes in the draft. **Cancel** or Esc restores the draft to the start of that edit. A parameter has its name, location, type and Required box, and **Schema** opens a JSON or YAML editor under it, with a switch to **Example**; a response has its status, description and media types. **Add parameter**, **Add response** and **Add request body** beside their sections open the new block straight away, even when the section is folded. In a referenced response editor, use **Shared response** to switch to another response definition from this contract. **Open definition** goes to that shared definition in Design, and **‹ GET /route** at the top returns. The parameter and request body pencils also open a larger description editor. In a response row, open **Examples**, **Headers**, or **Links** to see its entries and any available add and edit actions. Use the named rows to edit these entries, callbacks, and extensions as JSON or YAML. For other endpoint fields, open **Source**. Project **Design** still opens the raw field editor for shared definitions. **Delete operation…** (or **Remove from draft** for an endpoint only the draft has, which also has no **Try** or **New case** until it is applied) asks first. Without an endpoint, Design keeps the active section visible in its top navigation, and its breadcrumb ancestors open their exact location. The bar above Design always says whether changes are waiting to be applied.

### Working with an OpenAPI project

OpenAPI mode is experimental and off by default. Enable **OpenAPI mode (experimental)** in **Preferences** to import OpenAPI files or create contracts. Existing OpenAPI projects remain accessible.

1. Open **Manage → Import**, choose **OpenAPI**, and select a JSON or YAML file. The project selector marks it **(OpenAPI)**. Open **Problems** to review contract errors and warnings. **Open** takes you to the matching Design field or Source location. **Details** expands the finding.
2. Select an endpoint in the sidebar and use **Edit** on any block of its Docs page. Docs, Source and Problems follow the selected endpoint. **Source** displays the path item, including its methods and shared parameters; **Ctrl+F** searches it (Enter or the arrows step, Esc closes). Select **Contract root** to edit the entire document, including a path whose source cannot be isolated safely. Problems starts with findings for the endpoint and its path parameters. Choose **All contract problems** for shared schemas and other findings. **Paths** lets you add an endpoint, and changing a route moves all its methods. Docs marks what the draft changed until you select **Apply**. For nested schemas and examples, edit a JSON or YAML value and select **Save field**.
3. Choose a **Remote** from the endpoint's servers or enter a custom base URL. For the current app session the choice applies to every endpoint that declares the same servers; endpoints with their own `servers` list keep a separate choice. Use **Authorize** to enter a bearer token for that project and remote for the current app session. Saved cases keep their own URLs and credentials. Explicit request credentials take precedence and request logs mask authorization headers.
4. **Try** opens the endpoint's existing case, and **New case** creates another. Select an actionable reason beside **Send** to open the relevant request tab. A missing path value opens **Params** and focuses its field. Choose **Try draft** in the bar above the page (in Docs, or in Design) to send from a temporary case based on the unapplied endpoint. The temporary case and its responses disappear when you leave it. For query arrays declared with `style: form` and `explode: false`, enter JSON such as `[1, 2]` or `["open", "closed"]`. Required query arrays need at least one item after variables are resolved.
5. **Fill from contract** can generate URL-encoded and multipart text fields from examples or schema properties. Review the result before sending. The Body tab lists declared multipart file fields. For a multipart body containing files, prepare the complete payload separately and use **File** with a matching `Content-Type` header, including its boundary.

In **Problems**, choose **Open API tags** to edit the tag declarations for an undeclared tag, or **Show in Source** to jump to the field or its enclosing section. In **Design**, server rows show the URL and description.
