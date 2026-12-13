# Admin UI test checklist

Plain-English scenarios for the admin web UI (`static_ui/`). They exist so an agent or
engineer can quickly write and run ad-hoc Playwright (or similar) checks after changing
the UI. Nothing here is wired into `cargo test`; the Rust harness in `tests/http_harness.rs`
only confirms that the UI assets are served, not that the JavaScript works.

Format: each scenario has a **Given / When / Then** in plain English. Map them to
Playwright however is convenient (for example `page.getByRole`, `page.getByText`,
`page.evaluate`). Prefer role- and label-based selectors over CSS classes; the class
names are styling details and change often.

## Fixture

Run a throwaway server so tests never touch the real `config.yaml`:

1. `cargo build`
2. Save the fixture config below to a temp file (for example `/tmp/proxygen-e2e.yaml`).
3. Start the server on a non-default port:

   ```sh
   CONFIG_PATH=/tmp/proxygen-e2e.yaml PORT=18442 GROQ_API_KEY=dummy \
     ./target/debug/proxygen --admin-on-main-port
   ```

4. The admin UI is at `http://localhost:18442/admin/`, the public API at
   `http://localhost:18442/`. Because `Cargo.toml` enables `rust-embed`'s `debug-embed`
   feature, both UI and Rust edits require a `cargo build` and server restart before
   retesting.

The UI loads Preact, htm, and highlight.js from `unpkg.com` / `cdn.jsdelivr.net`, so the
browser running the tests needs outbound internet access unless those requests are
intercepted with `page.route()`.

```yaml
public_port: 18442
admin_port: 18443
api_keys:
  public: test-public-secret
  private: test-private-secret
tasks:
  summarize:
    system_prompt: Summarize each item clearly.
    llm_id: groq-primary
    fallback_llm_ids:
      - groq-backup
    rhai_transform: |-
      fn transform(input) {
          switch type_of(input) {
              "map" if input.contains("text") => input.text,
              "string" => input,
              _ => `${input}`
          }
      }
    sample_input:
      - The quick brown fox
      - text: This is not a pipe
    cache_ttl_seconds: 60
llms:
  groq-primary:
    base_url: http://127.0.0.1:18449/v1
    api_key: mock-key
    api_key_env: null
    model: mock-model-1
    timeout_seconds: 10
  groq-backup:
    base_url: http://127.0.0.1:18449/v1
    api_key: null
    api_key_env: GROQ_API_KEY
    model: mock-model-2
    timeout_seconds: 10
```

Anything under `tests/` is compiled by Cargo only when it is a top-level `.rs` file, so a
future `tests/e2e/` directory for Playwright specs will not interfere with `cargo test`.

### Mock LLM

The **Test task** scenarios call a real provider through the public API. Point the LLM
`base_url` at a tiny local mock that echoes the inputs, so no real provider is needed.
Any OpenAI-compatible stub works; a minimal Python one:

```sh
python3 - <<'EOF' &
import json, http.server, socketserver
class H(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        n = int(self.headers.get("Content-Length", 0))
        body = json.loads(self.rfile.read(n))
        items = json.loads(body["messages"][-1]["content"])
        reply = [f"ECHO: {item}" for item in items]
        payload = json.dumps({"choices": [{"message": {"content": json.dumps(reply)}}]}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)
    def log_message(self, *a): pass
socketserver.TCPServer.allow_reuse_address = True
socketserver.TCPServer(("127.0.0.1", 18449), H).serve_forever()
EOF
```

Check the mock's request parsing against `src/client/openai_v1.rs` if that client changes.

## Useful facts

- The API key is stored in `sessionStorage` under the key `proxygen.admin.apiKey`. It is
  never written to `localStorage` or cookies.
- Storage writes happen only after the key is verified against the server. A wrong key
  is never stored.
- Useful selectors: the unlock input has placeholder `Paste private API key`; the new
  task identifier has placeholder `e.g. summarize`; the new LLM identifier has
  placeholder `e.g. groq-primary`; the system prompt textarea's placeholder starts with
  `Describe the instructions`.
- Visible text to wait on: `Unlock admin gateway` (auth screen), `POST /textgen/<id>`
  (task editor header), `Used by tasks` (LLM editor), `Session locked.` (after lock).
- Each Playwright MCP browser context starts with empty storage, so "first visit" is
  simply a fresh browser. Opening a second tab (`browser_tabs new`) is a different
  browsing context: it must never see the first tab's key.

## Authentication and API key

1. **First visit requires a key when the server has one configured.**
   Given the fixture server is running, when the admin UI is opened, then the
   `Unlock admin gateway` card is shown with an empty, focused key input and no admin
   navigation is visible.

2. **No prompt when the server is open.**
   Given a server started with `api_keys.public` and `api_keys.private` both `null`, when
   the UI is opened, then it goes straight to the task list with no unlock card.

3. **Wrong key is rejected and not stored.**
   When `wrong-key` is submitted on the unlock card, then an `Unauthorized` error is
   shown on the card, the UI stays locked, and `sessionStorage` does not contain
   `proxygen.admin.apiKey`.

4. **Correct key unlocks and is stored in session storage only.**
   When `test-private-secret` is submitted, then the task list appears with
   `summarize` selected, `sessionStorage['proxygen.admin.apiKey']` equals the key, and
   `localStorage` and `document.cookie` contain no key.

5. **The key survives a page reload.**
   Given an unlocked tab, when the page is reloaded, then the task list appears again
   without the unlock card and without any prompt.

6. **The key is isolated per tab.**
   Given an unlocked tab, when the admin UI is opened in a new tab, then the new tab
   shows the unlock card and its `sessionStorage` is empty. The original tab remains
   unlocked.

7. **The key is purged when the tab closes.**
   Given an unlocked tab, when that tab is closed and the admin UI is opened in a fresh
   tab, then the unlock card is shown. (Browser session-restore features may bring back
   `sessionStorage` after a crash or "reopen closed tab"; that is browser behavior, not
   something the UI controls.)

8. **Clear key & lock purges the key.**
   Given an unlocked tab, when the header `API key active` button is clicked and
   `Clear key & lock` is chosen, then `sessionStorage` no longer contains the key, the
   configuration data is no longer displayed, and the unlock card shows `Session locked.`

9. **Update key.**
   Given an unlocked tab, when a different valid key is submitted in the API key modal,
   then a toast confirms the update and subsequent requests use the new key.

10. **A revoked key locks the UI on the next request.**
    Given an unlocked tab, when the server's private key is changed (edit the fixture
    file; hot reload picks it up within about five seconds) and any action is taken,
    then the UI returns to the unlock card, the stored key is purged, and an
    unauthorized / key-rejected error is shown.

## Tasks

11. **Create a task with an inline identifier.**
    Given an unlocked UI on the Tasks tab, when `+ New task` is clicked, the identifier
    `classify` and a system prompt are typed, a primary LLM is selected, and
    `Create task` is clicked, then a toast reports `Task "classify" created.`, the new
    task appears in the sidebar, and the editor header shows `POST /textgen/classify`.
    No native `window.prompt` dialog is used at any point.

12. **Create button is disabled until the form is valid.**
    When the new-task form is empty, then `Create task` is disabled. It becomes enabled
    once an identifier, a system prompt, and a primary LLM are set.

13. **Duplicate identifier is rejected in the form.**
    When a new task is given the identifier `summarize`, then an inline error says a
    task with that name already exists and `Create task` stays disabled.

14. **Edit and save an existing task.**
    Given `summarize` is selected, when the system prompt is changed, then an
    `Unsaved changes` pill and a `Discard changes` button appear. When `Save changes`
    is clicked, then a toast confirms the save, the pill disappears, and the server's
    config (`GET api/v1/tasks`) reflects the new prompt.

15. **Unsaved changes are guarded.**
    Given an edited, unsaved task form, when another task is clicked in the sidebar,
    then a `Discard unsaved changes?` dialog appears. Choosing `Discard changes`
    switches to the other task; choosing `Cancel` stays on the current task with the
    edits intact.

16. **Cmd/Ctrl+S saves the active form.**
    Given a dirty task form, when `Control+S` (or `Meta+S`) is pressed, then the form
    is submitted and the save toast appears.

17. **Invalid sample JSON blocks saving.**
    When the sample input textarea contains `{ not json`, then an inline `Invalid JSON`
    error appears and `Save changes` is disabled.

18. **Fallback LLMs are ordered.**
    Given `summarize` lists `groq-backup` as a fallback, when another LLM is added with
    its `+` chip, then it is appended as `#2`. The up/down buttons reorder the list and
    the `✕` button removes an entry. Selecting a fallback LLM as primary removes it from
    the fallback list.

19. **Test transform runs the Rhai script without saving.**
    Given the sample input contains the fixture sample, when `Test transform` is
    clicked, then a `Transform output` panel shows `["The quick brown fox", "This is not
    a pipe"]`. A script with an error (for example `fn transform(input) { nope }`) shows
    a `Transform error` panel instead.

20. **Delete a task with confirmation.**
    Given `classify` exists and is selected, when `Delete task` is clicked, then a
    dialog asks `Delete task "classify"?`. Confirming removes it from the sidebar and
    shows a `Deleted "classify".` toast. Cancelling leaves it untouched.

21. **Filtering the sidebar.**
    When `cla` is typed in the filter box with tasks `summarize` and `classify`, then
    only `classify` is listed. A term matching nothing shows a "No matches" message, and
    the `✕` button clears the filter.

21a. **Structured output JSON Schema on a task.**
    Given `summarize` is selected, when `Insert example schema` is clicked in the
    `Structured output` section, then a valid JSON Schema object populates the textarea,
    `Schema name` and `Strict schema mode` controls appear, and saving updates the task
    with `structured_output` (showing a `Schema` tag in the sidebar). Entering invalid
    JSON or a non-object JSON value (such as `[]`), or an invalid schema name (such as
    `bad name!`), shows an inline error and disables `Save changes`. Clicking `Clear
    schema` and saving removes `structured_output`.

21b. **Structured output compatibility warnings across Tasks and LLMs.**
    Given `groq-primary` has `Supports structured output` unchecked and saved, when a
    task using `groq-primary` has a JSON Schema configured, then a warning callout notes
    that `groq-primary` has structured output disabled and will be skipped at runtime.
    On `groq-primary`'s LLM editor, unchecking `Supports structured output` also warns
    if any referencing task uses structured output.

21c. **Temperature and thinking effort parameters on a task.**
    Given `summarize` is selected, then `Temperature` defaults to `0` and `Thinking
    effort` defaults to `Provider default (omitted)`. Entering a temperature outside
    `0–2` (such as `2.5`) shows an inline error and disables `Save changes`. Choosing a
    valid preset (e.g. `0.7`) and a thinking effort (e.g. `high`) and saving persists
    both values and shows `Effort: high` in the sidebar; selecting the `Default`
    temperature preset clears the input so `temperature` is saved as `null` and omitted
    from provider requests.

## Test task (live request)

22. **Recorded sample is the default input.**
    Given `summarize` is selected, when the `Test task` sub-tab is opened, then
    `Recorded sample` is active and the fixture's two sample items are displayed.

23. **Running the recorded sample calls the public API with the admin key.**
    When `Run task` is clicked, then the response panel shows `200 OK`, an `ECHO:` line
    for each sample item, the elapsed time, and `Cache: MISS` on the first run. Running
    it again shows `Cache: HIT` without calling the mock again.

24. **Custom text.**
    When `Custom text` is selected and `First line` and `Second line` are typed on
    separate lines with *Split each non-empty line* unchecked, then one item is sent.
    With the checkbox checked, two `ECHO:` lines come back.

25. **Custom JSON validation.**
    When `Custom JSON` contains a single object such as `{"text": "Hello"}`, then a
    `Wrap in [...]` button appears and `Run task` is disabled. After wrapping, the input
    is a valid one-item array and running it returns `ECHO: Hello`.

26. **Copy curl reflects the payload.**
    When `Copy curl` is clicked, then the clipboard contains a `curl -X POST` command for
    `/textgen/summarize` whose body is the current input array and whose key is
    redacted as `<YOUR_API_KEY>`.

27. **Separate admin port executes tasks directly without extra configuration.**
    Given the server runs with the default split ports (UI on `admin_port`, public API on
    `public_port`), when the admin UI is opened on `admin_port` and `Run task` is clicked,
    then the request succeeds directly against the same origin (`200 OK`, `ECHO:` lines,
    and `Cache: MISS` / `HIT`).

28. **Unsaved edits are kept when switching sub-tabs.**
    Given the Configuration form has unsaved edits, when the `Test task` sub-tab is
    opened, then a banner says there are unsaved edits. Returning via `Back to
    configuration` shows the edits intact.

29. **View cached history shortcut.**
    Given a successful run with caching enabled, when `View cached history` is clicked,
    then the `Cached history` sub-tab opens and lists an entry whose response contains
    the `ECHO:` lines.

## Cached history

30. **History loads automatically and can be refreshed.**
    When the `Cached history` sub-tab is opened, then entries are listed newest first
    with a request preview. `Refresh` reloads them, and the `10 / 25 / 50 / 100` buttons
    change the limit.

31. **Use a historical request as sample input.**
    When `Use as sample input` is clicked on an entry, then the Configuration sub-tab
    opens with that request in the sample input textarea.

32. **Empty and disabled-cache states.**
    A task with no cached requests shows "No cached requests recorded". A task with
    `cache_ttl_seconds: 0` shows a warning that caching is disabled.

## LLMs

33. **Create an LLM.**
    Given the LLMs tab, when `+ New LLM` is clicked and an identifier, base URL, model,
    and either an API key or an environment variable name are entered, then `Create LLM`
    is enabled and creating it shows a toast and selects the new LLM.

34. **Authentication is required.**
    When both the API key and environment variable fields are empty, then a warning asks
    for one of them and `Create LLM` / `Save changes` is disabled. When both are set, an
    informational note says the direct key takes precedence.

35. **Used by tasks.**
    Given `groq-primary` is selected, then the `Used by tasks` section lists `summarize`
    as Primary, and `groq-backup` shows it as `Fallback #1`. Clicking the chip switches
    to that task.

36. **Deleting a referenced LLM warns.**
    When `Delete LLM` is clicked on `groq-primary`, then the confirmation dialog warns
    that `summarize` still references it.

37. **Timeout presets.**
    When `60s` is clicked, then the timeout field shows `60`.

## General

38. **Reload config.**
    When `Reload config` in the header is clicked, then the UI re-fetches tasks and LLMs
    and shows a `Configuration reloaded` toast.

39. **Keyboard: Escape closes modals.**
    When any modal is open and `Escape` is pressed, then it closes without taking action.

40. **Toasts.**
    Success toasts disappear after about four seconds; error toasts stay until dismissed
    with their `✕` button.

41. **Running build revision is shown.**
    When the UI is unlocked, then the header shows the short git hash returned by
    `GET /health`.

42. **Dedicated admin port.**
    Given the default split-port server, when `http://localhost:9090/` is opened (root
    path, not `/admin/`), then the admin UI unlocks and loads tasks and LLMs normally.
