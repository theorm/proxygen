import { h, render } from "https://unpkg.com/preact@10.26.4?module";
import {
  useEffect,
  useRef,
  useState,
} from "https://unpkg.com/preact@10.26.4/hooks/dist/hooks.module.js";
import htm from "https://unpkg.com/htm@3.1.1?module";
import hljs from "https://cdn.jsdelivr.net/gh/highlightjs/cdn-release@11.11.1/build/es/highlight.min.js";
const html = htm.bind(h);

// Rhai is Rust-like, but has its own keywords and built-ins. Registering this
// lightweight grammar keeps the admin editor useful without adding a build step.
hljs.registerLanguage("rhai", () => ({
  name: "Rhai",
  keywords: {
    keyword:
      "let const fn private public export import if else switch match while for in loop break continue return throw try catch",
    literal: "true false null",
    built_in: "print debug type_of is_def_var is_def_fn len get set push pop insert remove",
  },
  contains: [
    hljs.C_LINE_COMMENT_MODE,
    hljs.C_BLOCK_COMMENT_MODE,
    hljs.QUOTE_STRING_MODE,
    hljs.APOS_STRING_MODE,
    hljs.C_NUMBER_MODE,
    { className: "function", beginKeywords: "fn", end: /[{;]/, excludeEnd: true },
  ],
}));
let apiKey = "";
async function api(path, options = {}) {
  const headers = {
    ...(options.body ? { "Content-Type": "application/json" } : {}),
    ...(apiKey ? { "X-API-Key": apiKey } : {}),
  };
  const r = await fetch(path, { ...options, headers });
  if (r.status === 401) throw new Error("Unauthorized: set the private API key.");
  if (!r.ok) throw new Error((await r.text()) || r.statusText);
  return r.status === 204 ? null : r.json();
}
const blankTask = () => ({
  system_prompt: "",
  llm_id: "",
  fallback_llm_ids: [],
  rhai_transform: null,
  cache_ttl_seconds: 0,
});
const blankLlm = () => ({
  base_url: "https://api.groq.com/openai/v1",
  api_key_env: "GROQ_API_KEY",
  model: "llama-3.3-70b-versatile",
  timeout_seconds: 20,
});
function RhaiEditor({ value, onChange }) {
  const input = useRef(null);
  const preview = useRef(null);
  const highlighted = hljs.highlight(value, { language: "rhai" }).value;
  const syncScroll = () => {
    preview.current.scrollTop = input.current.scrollTop;
    preview.current.scrollLeft = input.current.scrollLeft;
  };
  return html`<div class="code-editor">
    <pre ref=${preview} aria-hidden="true"><code class="hljs language-rhai" dangerouslySetInnerHTML=${{ __html: highlighted }}></code></pre>
    <textarea
      ref=${input}
      class="code-input"
      value=${value}
      onInput=${(e) => onChange(e.target.value)}
      onScroll=${syncScroll}
      spellcheck="false"
      rows="12"
      aria-label="Rhai transform"
    ></textarea>
  </div>`;
}

function TaskForm({ value, llmIds, onSave }) {
  const [form, setForm] = useState(value);
  useEffect(() => setForm(value), [value]);
  const change = (field, next) => setForm({ ...form, [field]: next });
  return html`<form onSubmit=${(e) => { e.preventDefault(); onSave(form); }}>
    <label>System prompt<textarea value=${form.system_prompt} onInput=${(e) => change("system_prompt", e.target.value)} rows="7" required></textarea></label>
    <div class="form-grid">
      <label>Primary LLM<select value=${form.llm_id} onChange=${(e) => change("llm_id", e.target.value)} required><option value="" disabled>Select an LLM</option>${llmIds.map((llmId) => html`<option value=${llmId}>${llmId}</option>`)}</select></label>
      <label>Cache TTL (seconds)<input type="number" min="0" step="1" value=${form.cache_ttl_seconds} onInput=${(e) => change("cache_ttl_seconds", Number(e.target.value) || 0)} required /></label>
    </div>
    <label>Fallback LLMs<select multiple size="4" value=${form.fallback_llm_ids} onChange=${(e) => change("fallback_llm_ids", Array.from(e.target.selectedOptions, (option) => option.value))}>${llmIds.filter((llmId) => llmId !== form.llm_id).map((llmId) => html`<option value=${llmId}>${llmId}</option>`)}</select><small>Hold Command/Ctrl to select more than one.</small></label>
    <label>Rhai transform <span class="optional">(optional)</span><${RhaiEditor} value=${form.rhai_transform || ""} onChange=${(next) => change("rhai_transform", next || null)} /></label>
    <button type="submit">Save</button>
    <p>Set cache TTL to 0 to disable caching.</p>
  </form>`;
}

function LlmForm({ value, onSave }) {
  const [form, setForm] = useState(value);
  useEffect(() => setForm(value), [value]);
  const change = (field, next) => setForm({ ...form, [field]: next });
  return html`<form onSubmit=${(e) => { e.preventDefault(); onSave(form); }}>
    <label>Base URL<input type="url" value=${form.base_url} onInput=${(e) => change("base_url", e.target.value)} required /></label>
    <div class="form-grid">
      <label>API key environment variable<input value=${form.api_key_env} onInput=${(e) => change("api_key_env", e.target.value)} required /></label>
      <label>Timeout (seconds)<input type="number" min="0" step="1" value=${form.timeout_seconds} onInput=${(e) => change("timeout_seconds", Number(e.target.value) || 0)} required /></label>
    </div>
    <label>Model<input value=${form.model} onInput=${(e) => change("model", e.target.value)} required /></label>
    <button type="submit">Save</button>
    <p>Use the name of the environment variable that holds this provider's API key.</p>
  </form>`;
}

function Editor({ kind, id, value, llmIds, onSave, onDelete }) {
  return html`<section class="editor">
    <p>
      Identifier:
      <strong>${id || "new item (you will be prompted when saving)"}</strong>
    </p>
    ${kind === "task" ? html`<${TaskForm} key=${id} value=${value} llmIds=${llmIds} onSave=${onSave} />` : html`<${LlmForm} key=${id} value=${value} onSave=${onSave} />`}
    ${id && html`<button class="danger" onClick=${onDelete}>Delete</button>`}
  </section>`;
}
function App() {
  const [tab, setTab] = useState("tasks"),
    [data, setData] = useState({ tasks: {}, llms: {} }),
    [selected, setSelected] = useState(""),
    [err, setErr] = useState("");
  const load = async () => {
    try {
      setData({
        tasks: await api("api/v1/tasks"),
        llms: await api("api/v1/llms"),
      });
      setErr("");
    } catch (e) {
      setErr(e.message);
    }
  };
  useEffect(() => {
    if (!apiKey) {
      apiKey =
        window.prompt("Private API key (leave blank if no keys are configured):") || "";
    }
    load();
  }, []);
  const items = data[tab];
  const value = selected
    ? items[selected]
    : tab === "tasks"
      ? blankTask()
      : blankLlm();
  const save = async (v) => {
    let id = selected || window.prompt(`New ${tab.slice(0, -1)} identifier:`);
    if (!id) return;
    try {
      await api(`api/v1/${tab}/${encodeURIComponent(id)}`, {
        method: selected ? "PUT" : "POST",
        body: JSON.stringify(v),
      });
      setSelected(id);
      load();
    } catch (e) {
      setErr(e.message);
    }
  };
  const del = async () => {
    if (confirm(`Delete ${selected}?`)) {
      await api(`api/v1/${tab}/${encodeURIComponent(selected)}`, {
        method: "DELETE",
      });
      setSelected("");
      load();
    }
  };
  return html`<header>
      <h1>Proxygen</h1>
      <span>Admin gateway</span>
    </header>
    ${err && html`<aside>${err} <button onClick=${load}>Retry</button></aside>`}
    <nav>
      ${["tasks", "llms"].map(
        (t) =>
          html`<button
            class=${tab === t ? "active" : ""}
            onClick=${() => {
              setTab(t);
              setSelected("");
            }}
          >
            ${t}
          </button>`,
      )}
    </nav>
    <div class="grid">
      <section class="list">
        <button onClick=${() => setSelected("")}>
          + New ${tab.slice(0, -1)}</button
        >${Object.keys(items).map(
          (k) =>
            html`<button
              class=${selected === k ? "selected" : ""}
              onClick=${() => setSelected(k)}
            >
              ${k}
            </button>`,
        )}
      </section>
      <${Editor}
        kind=${tab.slice(0, -1)}
        id=${selected}
        value=${value}
        llmIds=${Object.keys(data.llms)}
        onSave=${save}
        onDelete=${del}
      />
    </div>`;
}
render(html`<${App} />`, document.getElementById("app"));
