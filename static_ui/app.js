import { h, render } from "https://unpkg.com/preact@10.26.4?module";
import {
  useEffect,
  useState,
} from "https://unpkg.com/preact@10.26.4/hooks/dist/hooks.module.js";
import htm from "https://unpkg.com/htm@3.1.1?module";
const html = htm.bind(h);
let token = "";
async function api(path, options = {}) {
  const headers = {
    ...(options.body ? { "Content-Type": "application/json" } : {}),
    ...(token ? { Authorization: `Bearer ${token}` } : {}),
  };
  const r = await fetch(path, { ...options, headers });
  if (r.status === 401) throw new Error("Unauthorized: set the admin token.");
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
function Editor({ kind, id, value, onSave, onDelete }) {
  const [text, setText] = useState(JSON.stringify(value, null, 2));
  useEffect(() => setText(JSON.stringify(value, null, 2)), [id]);
  return html`<section class="editor">
    <p>
      Identifier:
      <strong>${id || "new item (you will be prompted when saving)"}</strong>
    </p>
    <label
      >Configuration JSON<textarea
        value=${text}
        onInput=${(e) => setText(e.target.value)}
        rows="18"
      ></textarea>
    </label>
    <div>
      <button
        onClick=${() => {
          try {
            onSave(JSON.parse(text));
          } catch (e) {
            alert("Invalid JSON: " + e.message);
          }
        }}
      >
        Save</button
      >${id && html`<button class="danger" onClick=${onDelete}>Delete</button>`}
    </div>
    <p>
      ${kind === "task"
        ? "Set cache_ttl_seconds to 0 to disable caching; rhai_transform may be null."
        : "api_key_env names the environment variable holding the key."}
    </p>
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
        tasks: await api("/api/v1/tasks"),
        llms: await api("/api/v1/llms"),
      });
      setErr("");
    } catch (e) {
      setErr(e.message);
    }
  };
  useEffect(() => {
    if (!token) {
      token =
        window.prompt("Admin API token (leave blank if not configured):") || "";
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
      await api(`/api/v1/${tab}/${encodeURIComponent(id)}`, {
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
      await api(`/api/v1/${tab}/${encodeURIComponent(selected)}`, {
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
        onSave=${save}
        onDelete=${del}
      />
    </div>`;
}
render(html`<${App} />`, document.getElementById("app"));
