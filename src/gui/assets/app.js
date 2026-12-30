"use strict";

const state = { accounts: [], auth: [], busy: false };

const $ = (selector) => document.querySelector(selector);
const $$ = (selector) => Array.from(document.querySelectorAll(selector));

function notice(message, error = false) {
  const element = $("#notice");
  element.textContent = message;
  element.classList.toggle("error", error);
  element.hidden = false;
  window.clearTimeout(notice.timer);
  if (!error) {
    notice.timer = window.setTimeout(() => { element.hidden = true; }, 6000);
  }
}

async function api(path, options = {}) {
  const headers = { "X-GUI-Request": "1" };
  if (options.body) headers["Content-Type"] = "application/json";
  const response = await fetch(path, {
    credentials: "same-origin",
    ...options,
    headers: { ...headers, ...(options.headers || {}) },
  });
  let payload = null;
  try {
    payload = await response.json();
  } catch {
    throw new Error(`Request failed with HTTP ${response.status}`);
  }
  if (!response.ok || payload.ok === false) {
    throw new Error(payload.error || `Request failed with HTTP ${response.status}`);
  }
  return payload.data;
}

function setBusy(busy) {
  state.busy = busy;
  $$("button").forEach((button) => {
    if (button.dataset.always === "true") return;
    button.disabled = busy;
  });
}

function textCell(value) {
  const cell = document.createElement("td");
  cell.textContent = value == null ? "" : String(value);
  return cell;
}

function button(label, action, name, extra = {}) {
  const element = document.createElement("button");
  element.type = "button";
  element.textContent = label;
  element.dataset.action = action;
  if (name != null) element.dataset.name = name;
  if (extra.secondary) element.className = "secondary";
  if (extra.danger) element.className = "danger";
  if (extra.value != null) element.dataset.value = extra.value;
  return element;
}

function renderAccounts() {
  const body = $("#accounts-body");
  body.replaceChildren();
  if (!state.accounts.length) {
    const row = document.createElement("tr");
    const cell = textCell("No accounts are stored.");
    cell.colSpan = 6;
    row.append(cell);
    body.append(row);
    return;
  }
  for (const account of state.accounts) {
    const row = document.createElement("tr");
    row.append(
      textCell(account.name),
      textCell(account.lifecycle),
      textCell(account.status),
      textCell(`${account.host}:${account.port}`),
      textCell(account.cached_only_serving ? "enabled" : "disabled"),
    );
    const actions = document.createElement("td");
    const wrapper = document.createElement("div");
    wrapper.className = "actions";
    wrapper.append(button("Show", "show", account.name, { secondary: true }));
    if (account.lifecycle === "disabled") {
      wrapper.append(button("Enable", "enable", account.name, { secondary: true }));
    } else {
      wrapper.append(button("Disable", "disable", account.name, { secondary: true }));
    }
    if (account.lifecycle !== "cached_only") {
      wrapper.append(button("Remove", "remove", account.name, { secondary: true }));
    }
    wrapper.append(button(
      account.cached_only_serving ? "Disable cached-only" : "Enable cached-only",
      "cached-only",
      account.name,
      { secondary: true, value: account.cached_only_serving ? "false" : "true" },
    ));
    wrapper.append(button("Purge", "purge", account.name, { danger: true }));
    actions.append(wrapper);
    row.append(actions);
    body.append(row);
  }
}

function renderAuth() {
  const body = $("#auth-body");
  body.replaceChildren();
  if (!state.auth.length) {
    const row = document.createElement("tr");
    const cell = textCell("No account authentication records.");
    cell.colSpan = 6;
    row.append(cell);
    body.append(row);
    return;
  }
  for (const record of state.auth) {
    const row = document.createElement("tr");
    row.append(
      textCell(record.name),
      textCell(record.lifecycle),
      textCell(record.method),
      textCell(record.state),
      textCell(record.has_secret ? "available" : "missing"),
    );
    const actions = document.createElement("td");
    actions.append(button("Revoke", "revoke", record.name, { danger: true }));
    row.append(actions);
    body.append(row);
  }
}

function fillSelect(select, entries) {
  const current = select.value;
  select.replaceChildren();
  for (const [value, label] of entries) {
    const option = document.createElement("option");
    option.value = value;
    option.textContent = label;
    select.append(option);
  }
  if (entries.some(([value]) => value === current)) select.value = current;
}

function renderAll() {
  renderAccounts();
  renderAuth();
  fillSelect(
    $("#auth-account"),
    state.accounts.map((account) => [account.name, account.name]),
  );
}

async function refreshAll() {
  setBusy(true);
  try {
    const snapshot = await api("/api/snapshot");
    state.accounts = snapshot.accounts || [];
    state.auth = snapshot.auth || [];
    renderAll();
  } catch (error) {
    notice(error.message, true);
  } finally {
    setBusy(false);
  }
}

function switchPage(page) {
  const target = page === "auth" ? "auth" : "accounts";
  for (const section of $$(".page")) {
    section.hidden = section.id !== `page-${target}`;
  }
  for (const nav of $$(".nav-button")) {
    nav.classList.toggle("active", nav.dataset.pageTarget === target);
  }
  history.replaceState(null, "", `/#${target}`);
}

async function submitJson(path, body, message) {
  setBusy(true);
  try {
    await api(path, { method: "POST", body: JSON.stringify(body) });
    notice(message);
    await refreshAll();
    return true;
  } catch (error) {
    notice(error.message, true);
    return false;
  } finally {
    setBusy(false);
  }
}

function formValues(form) {
  const values = {};
  for (const element of form.elements) {
    if (!element.name) continue;
    if (element.type === "checkbox") values[element.name] = element.checked;
    else if (element.type === "number") values[element.name] = Number(element.value);
    else values[element.name] = element.value;
  }
  return values;
}

function authResultMessage(result) {
  let message = "Authentication verified for this server run.";
  const saved = result && result.password_saved;
  if (saved === true) {
    message = "Authentication verified; password saved in the system keyring.";
  } else if (saved === false) {
    message = "Authentication verified, but the password was not saved.";
  }
  const warnings = (result && result.warnings) || [];
  if (warnings.length) message = `${message} ${warnings.join(" ")}`;
  return message;
}

function saveResultMessage(result) {
  let message =
    result && result.password_saved === true
      ? "Password saved in the system keyring."
      : "The password was not saved in the system keyring.";
  const warnings = (result && result.warnings) || [];
  if (warnings.length) message = `${message} ${warnings.join(" ")}`;
  return message;
}

async function offerPasswordSave(values) {
  const prompt = `Save the verified password for ${values.account} in the system keyring?`;
  if (!window.confirm(prompt)) return;
  const result = await api("/api/auth/save-password", {
    method: "POST",
    body: JSON.stringify({ account: values.account, secret: values.secret }),
  });
  notice(saveResultMessage(result), result.password_saved !== true);
}

function optional(value) {
  return value && value.trim() ? value.trim() : null;
}

function clearSecrets(form) {
  for (const input of form.querySelectorAll('input[type="password"]')) input.value = "";
}

$("#accounts-body").addEventListener("click", async (event) => {
  const target = event.target.closest("button[data-action]");
  if (!target) return;
  const name = target.dataset.name;
  const action = target.dataset.action;
  if (action === "purge" && !window.confirm(`Permanently purge ${name} and all cached content?`)) return;
  try {
    setBusy(true);
    if (action === "show") {
      const detail = await api(`/api/accounts/${encodeURIComponent(name)}`);
      const pre = $("#account-detail");
      pre.textContent = JSON.stringify(detail, null, 2);
      pre.hidden = false;
      return;
    }
    if (action === "cached-only") {
      await api(`/api/accounts/${encodeURIComponent(name)}/cached-only`, {
        method: "POST",
        body: JSON.stringify({ enabled: target.dataset.value === "true" }),
      });
    } else if (action === "purge") {
      await api(`/api/accounts/${encodeURIComponent(name)}`, { method: "DELETE" });
    } else {
      await api(`/api/accounts/${encodeURIComponent(name)}/lifecycle`, {
        method: "POST",
        body: JSON.stringify({ action }),
      });
    }
    notice(`Account ${name}: ${action} completed.`);
    await refreshAll();
  } catch (error) {
    notice(error.message, true);
  } finally {
    setBusy(false);
  }
});

$("#auth-body").addEventListener("click", async (event) => {
  const target = event.target.closest("button[data-action=revoke]");
  if (!target) return;
  try {
    setBusy(true);
    await api("/api/auth/revoke", {
      method: "POST",
      body: JSON.stringify({ account: target.dataset.name }),
    });
    notice(`Revoked runtime credential for ${target.dataset.name}.`);
    await refreshAll();
  } catch (error) {
    notice(error.message, true);
  } finally {
    setBusy(false);
  }
});

$("#account-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const form = event.currentTarget;
  const values = formValues(form);
  values.tls_server_name = optional(values.tls_server_name);
  const success = await submitJson("/api/accounts", values, `Account ${values.name} added.`);
  if (success) {
    clearSecrets(form);
    $("#account-dialog").close();
  }
});

$("#start-auth-form").addEventListener("submit", async (event) => {
  event.preventDefault();
  const form = event.currentTarget;
  const values = formValues(form);
  values.save_password = values.save_password === "on";
  values.secret = optional(values.secret);
  values.certificate_file = optional(values.certificate_file);
  values.oauth_token_endpoint = optional(values.oauth_token_endpoint);
  values.oauth_client_id = optional(values.oauth_client_id);
  values.oauth_scope = optional(values.oauth_scope);
  if (values.method !== "kerberos" && !values.secret && !values.certificate_file) {
    notice("This authentication method requires a secret or certificate.", true);
    return;
  }
  if (values.method === "oauth" && (!values.oauth_token_endpoint || !values.oauth_client_id)) {
    notice("OAuth requires a token endpoint and client ID.", true);
    return;
  }
  setBusy(true);
  try {
    const result = await api("/api/auth/start", {
      method: "POST",
      body: JSON.stringify(values),
    });
    notice(authResultMessage(result));
    if (result && result.save_password_offer === true && values.secret) {
      await offerPasswordSave(values);
    }
    clearSecrets(form);
    await refreshAll();
  } catch (error) {
    notice(error.message, true);
  } finally {
    setBusy(false);
  }
});

$("#open-account-dialog").addEventListener("click", () => $("#account-dialog").showModal());
$("#close-account-dialog").addEventListener("click", () => $("#account-dialog").close());
$("#cancel-account-dialog").addEventListener("click", () => $("#account-dialog").close());
$("#refresh-accounts").addEventListener("click", refreshAll);
$("#refresh-auth").addEventListener("click", refreshAll);
for (const nav of $$(".nav-button")) {
  nav.addEventListener("click", () => switchPage(nav.dataset.pageTarget));
}
window.addEventListener("hashchange", () => switchPage(location.hash.slice(1)));

const hashPage = window.location.hash.replace(/^#/, "");
const initial = hashPage === "auth" || hashPage === "accounts"
  ? hashPage
  : (document.body.dataset.page === "auth" ? "auth" : "accounts");
history.replaceState(null, "", `/#${initial}`);
switchPage(initial);
refreshAll();
