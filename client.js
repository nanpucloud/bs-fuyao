/* 扶摇数据源 插件前端：专属设置页管理占位密钥与查询默认值（不接触/不回显明文）。 */
(function () {
  const PLUGIN_ID = "bs-fuyao-source";
  const DISPLAY_NAME = "扶摇数据源";
  const SUMMARY = "填入 扶摇 密钥后，可在铂书里读取 A 股、指数、基金、期货、期权、资讯等 14 个数据域。";
  const CAPABILITIES = ["A 股日线/快照/除复权：OHLCV、复权、分红送股", "财务三表与指标、估值快照", "指数行情、成分股、同花顺指数目录", "涨停池/跌停池/炸板/连板天梯/龙虎榜/热榜", "基金资料、净值、持仓、业绩、经理、QDII 额度", "期货/期权行情、持仓、仓单、基差、合约资料", "资讯快讯/公告/专题、A 股与港股打新日历", "按知识时点读取，横截面数据用 as_of，适合回测", "默认每秒 15 次请求，自动退避"];
  const SECRET_LABELS = {"BOSHU_FUYAO_API_KEY": "扶摇密钥"};
  const LINKS = {"docs": "https://fuyao.aicubes.cn/docs/", "api_key": "https://fuyao.aicubes.cn/admin/"};

  function el(tag, cls, text) {
    const node = document.createElement(tag);
    if (cls) node.className = cls;
    if (text !== undefined && text !== null) node.textContent = String(text);
    return node;
  }

  function button(label, handler, primary) {
    const node = el("button", primary ? "bs-data-button bs-data-primary" : "bs-data-button", label);
    node.type = "button";
    node.addEventListener("click", handler);
    return node;
  }

  function link(url, label) {
    const node = el("a", "bs-data-link", label);
    node.href = url;
    node.target = "_blank";
    node.rel = "noopener noreferrer";
    return node;
  }

  function badge(text, ok) {
    return el("span", "bs-data-badge " + (ok ? "is-ok" : "is-warn"), text);
  }

  function notify(message, ok) {
    if (window.WorkspacePanels && window.WorkspacePanels.toast) {
      window.WorkspacePanels.toast(message, ok ? "ok" : "fail");
    }
  }

  function groupFields(fields) {
    const groups = new Map();
    (fields || []).forEach((field) => {
      const name = field.group || "常用设置";
      if (!groups.has(name)) groups.set(name, []);
      groups.get(name).push(field);
    });
    return Array.from(groups.entries());
  }

  function controlFor(field, value) {
    const current = value !== undefined ? value : field.default;
    if (field.type === "boolean") {
      const box = el("input", "bs-data-check");
      box.type = "checkbox";
      box.checked = Boolean(current);
      return box;
    }
    if (field.type === "enum") {
      const select = el("select", "bs-data-input");
      const labels = field.enumLabels || {};
      (field.enum || []).forEach((option) => {
        const node = el("option", "", String(labels[String(option)] || option));
        node.value = String(option);
        if (current !== undefined && current !== null && String(option) === String(current)) node.selected = true;
        select.append(node);
      });
      if (current !== undefined && current !== null) select.value = String(current);
      return select;
    }
    if (field.type === "array") {
      const area = el("textarea", "bs-data-input");
      area.rows = 2;
      area.value = current === undefined || current === null ? "" : JSON.stringify(current);
      return area;
    }
    const input = el("input", "bs-data-input");
    input.type = field.type === "integer" || field.type === "number" ? "number" : "text";
    input.value = current === undefined || current === null ? "" : String(current);
    if (field.placeholder) input.placeholder = String(field.placeholder);
    return input;
  }

  function readValue(field, control) {
    if (field.type === "boolean") return Boolean(control.checked);
    if (field.type === "integer" || field.type === "number") {
      const raw = String(control.value || "").trim();
      return raw === "" ? undefined : Number(raw);
    }
    if (field.type === "enum") return control.value;
    if (field.type === "array") {
      const raw = String(control.value || "").trim();
      return raw === "" ? undefined : JSON.parse(raw);
    }
    return control.value;
  }

  function renderSecrets(api, row, reload) {
    if (!row.secrets || !row.secrets.length) return null;
    const card = el("section", "bs-data-card");
    card.append(el("h4", "", "密钥与凭据"));
    const feedback = el("div", "bs-data-hint", "密钥只写不回显；留空保存表示保持不变。");
    row.secrets.forEach((secret) => {
      const label = String(SECRET_LABELS[secret.name] || secret.label || secret.name);
      const box = el("div", "bs-data-secret");
      const head = el("div", "bs-data-secret-head");
      head.append(el("span", "bs-data-label", label), badge(secret.configured ? "已设置" : "未设置", Boolean(secret.configured)));
      if (secret.configured && secret.key_id) head.append(el("span", "bs-data-hint", "指纹 " + String(secret.key_id)));
      const input = el("input", "bs-data-input");
      input.type = "password";
      input.autocomplete = "new-password";
      input.placeholder = "输入" + label + "（只写不回显）";
      const actions = el("div", "bs-data-actions");
      actions.append(
        button("保存密钥", async () => {
          const value = String(input.value || "").trim();
          if (!value) { feedback.textContent = "请输入" + label; return; }
          try {
            await api.setSecret(secret.name, value);
            input.value = "";
            notify(label + "已保存", true);
            reload();
          } catch (error) {
            feedback.textContent = "保存密钥失败：" + error.message;
            notify("密钥保存失败", false);
          }
        }, true),
        button("清除", async () => {
          try {
            await api.setSecret(secret.name, "");
            notify(label + "已清除", true);
            reload();
          } catch (error) {
            feedback.textContent = "清除密钥失败：" + error.message;
            notify("密钥清除失败", false);
          }
        }, false)
      );
      box.append(head, input, actions);
      card.append(box);
    });
    card.append(feedback);
    return card;
  }

  function renderConfig(api, row, reload) {
    if (!row.fields || !row.fields.length) return null;
    const card = el("section", "bs-data-card");
    card.append(el("h4", "", "配置参数"));
    const feedback = el("div", "bs-data-hint", "");
    const controls = [];
    groupFields(row.fields).forEach(([group, fields], index) => {
      const box = el("details", "bs-data-group");
      box.open = group !== "高级" && index < 2;
      box.append(el("summary", "", group + "（" + fields.length + " 项）"));
      const grid = el("div", "bs-data-grid");
      fields.forEach((field) => {
        const wrap = el("label", "bs-data-field");
        wrap.append(el("span", "bs-data-label", String(field.title || field.name)));
        const control = controlFor(field, (row.value || {})[field.name]);
        wrap.append(control);
        if (field.description) wrap.append(el("span", "bs-data-hint", String(field.description)));
        grid.append(wrap);
        controls.push({ field: field, control: control });
      });
      box.append(grid);
      card.append(box);
    });
    const actions = el("div", "bs-data-actions");
    actions.append(
      button("保存设置", async () => {
        const values = {};
        try {
          controls.forEach((item) => {
            const value = readValue(item.field, item.control);
            if (value !== undefined) values[item.field.name] = value;
          });
          await api.save(values, row.revision);
          notify("设置已保存", true);
          reload();
        } catch (error) {
          feedback.textContent = "保存失败：" + error.message;
          notify("设置保存失败", false);
        }
      }, true)
    );
    card.append(actions, feedback);
    return card;
  }

  function renderPage(container, row, api) {
    container.replaceChildren();
    const reload = () => renderHost(container);
    const wrap = el("div", "bs-data-page");
    const head = el("div", "bs-data-head");
    head.append(el("h3", "", DISPLAY_NAME + " · 专属设置"), badge("插件设置页", true));
    wrap.append(head);
    wrap.append(el("p", "bs-data-hint", "修改会立即生效并写入本机记录；密钥只写不回显。"));
    if (SUMMARY) wrap.append(el("p", "bs-data-summary", String(SUMMARY)));
    const actions = el("div", "bs-data-actions");
    actions.append(button("刷新", () => reload(), false));
    if (LINKS.api_key) actions.append(link(String(LINKS.api_key), "申请 / 管理密钥"));
    if (LINKS.docs) actions.append(link(String(LINKS.docs), "插件文档"));
    wrap.append(actions);
    if (CAPABILITIES && CAPABILITIES.length) {
      const details = el("details", "bs-data-capabilities");
      details.append(el("summary", "", "能力说明（" + CAPABILITIES.length + " 项）"));
      const list = el("ul", "");
      CAPABILITIES.forEach((item) => list.append(el("li", "", String(item))));
      details.append(list);
      wrap.append(details);
    }
    const secrets = renderSecrets(api, row, reload);
    if (secrets) wrap.append(secrets);
    const config = renderConfig(api, row, reload);
    if (config) wrap.append(config);
    if (!secrets && !config) wrap.append(el("div", "bs-data-hint", "该插件没有可配置的参数或密钥。"));
    container.append(wrap);
  }

  function renderHost(container) {
    container.replaceChildren(el("div", "bs-data-hint", "正在读取设置…"));
    if (!window.BoshuUi || !window.BoshuUi.pluginSettings) {
      container.replaceChildren(el("div", "bs-data-error", "宿主版本不支持插件设置助手。"));
      return;
    }
    const api = window.BoshuUi.pluginSettings(PLUGIN_ID);
    api.load().then((row) => renderPage(container, row || {}, api)).catch((error) => {
      container.replaceChildren(el("div", "bs-data-error", "读取失败：" + error.message));
    });
  }

  if (window.BoshuUi) {
    window.BoshuUi.registerPage("settings", renderHost);
  }
})();
