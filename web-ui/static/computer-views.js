// Views for a computer: live Pi output and the process list, shown one at a
// time below a fixed button bar. Clicking a button opens its view, another
// button switches to that view, and the open button closes it. Each view polls
// only while visible.
(() => {
  // Live Pi output. A small terminal model replays cursor movement and erasure
  // so redrawn screens read as text. Reading never attaches to the session.
  const maxOutputLines = 5000;

  const zeroWidth = /^[\p{Mn}\p{Me}​-‏︀-️]$/u;
  // Emoji drawn as pictures by default, which terminals give two columns.
  const emoji = /^\p{Emoji_Presentation}$/u;
  // Terminal columns a character occupies. Emoji take two and combining marks
  // none; other wide scripts are treated as one column.
  function width(char) {
    if (zeroWidth.test(char)) return 0;
    return emoji.test(char) ? 2 : 1;
  }

  function outputViewer(view) {
    const url = view.dataset.outputUrl;
    let polling = false;

    const decoder = new TextDecoder();
    let lines = [[]];
    let row = 0;
    let col = 0;
    let cols = 80;
    let rows = 24;
    let saved = [0, 0];
    let pending = "";
    let cursor = 0;
    let scheduled = false;
    let followed = false;

    const top = () => Math.max(0, lines.length - rows);
    function line(index) {
      while (lines.length <= index) lines.push([]);
      return lines[index];
    }
    function newline() {
      row += 1;
      line(row);
      if (lines.length > maxOutputLines) {
        const drop = lines.length - maxOutputLines;
        lines = lines.slice(drop);
        row -= drop;
      }
    }
    // Cells hold whole characters. A wide character fills its cell and leaves
    // an empty one after it; a combining character joins the previous cell.
    function put(char) {
      const columns = width(char);
      const current = line(row);
      if (columns === 0) {
        if (col > 0 && current[col - 1] !== undefined) current[col - 1] += char;
        return;
      }
      if (col > 0 && col + columns > cols) {
        col = 0;
        newline();
        put(char);
        return;
      }
      while (current.length < col) current.push(" ");
      current[col] = char;
      if (columns === 2) current[col + 1] = "";
      col += columns;
    }
    function eraseLine(mode) {
      const current = line(row);
      if (mode === 2) current.length = 0;
      else if (mode === 1) for (let i = 0; i <= col && i < current.length; i += 1) current[i] = " ";
      else current.length = Math.min(current.length, col);
    }
    function eraseDisplay(mode) {
      if (mode === 3) {
        // Clearing scrollback: keep only the visible screen.
        const drop = top();
        lines = lines.slice(drop);
        row = Math.max(0, row - drop);
        return;
      }
      let first = top();
      let last = lines.length - 1;
      if (mode === 0) { eraseLine(0); first = row + 1; }
      if (mode === 1) { eraseLine(1); last = row - 1; }
      for (let i = first; i <= last; i += 1) lines[i].length = 0;
    }
    function csi(body, final) {
      if (body.startsWith("?") || body.startsWith(">") || body.startsWith("=")) return;
      const params = body.split(";").map((value) => parseInt(value, 10));
      const n = Number.isFinite(params[0]) && params[0] > 0 ? params[0] : 1;
      switch (final) {
        case "A": row = Math.max(top(), row - n); break;
        case "B": row += n; line(row); break;
        case "C": col = Math.min(cols - 1, col + n); break;
        case "D": col = Math.max(0, col - n); break;
        case "E": row += n; col = 0; line(row); break;
        case "F": row = Math.max(top(), row - n); col = 0; break;
        case "G": col = Math.min(cols - 1, n - 1); break;
        case "H": case "f": {
          const r = Number.isFinite(params[0]) && params[0] > 0 ? params[0] : 1;
          const c = Number.isFinite(params[1]) && params[1] > 0 ? params[1] : 1;
          row = top() + r - 1;
          col = Math.min(cols - 1, c - 1);
          line(row);
          break;
        }
        case "J": eraseDisplay(Number.isFinite(params[0]) ? params[0] : 0); break;
        case "K": eraseLine(Number.isFinite(params[0]) ? params[0] : 0); break;
        case "s": saved = [row, col]; break;
        case "u": [row, col] = saved; line(row); break;
        default: break;
      }
    }
    function write(text) {
      text = pending + text;
      pending = "";
      let i = 0;
      while (i < text.length) {
        // Read whole code points so surrogate pairs are never split.
        const char = String.fromCodePoint(text.codePointAt(i));
        if (char === "\x1b") {
          const next = text[i + 1];
          if (next === undefined) { pending = text.slice(i); return; }
          if (next === "[") {
            let end = i + 2;
            while (end < text.length && !/[\x40-\x7e]/.test(text[end])) end += 1;
            if (end >= text.length) { pending = text.slice(i); return; }
            csi(text.slice(i + 2, end), text[end]);
            i = end + 1;
          } else if (next === "]" || next === "P" || next === "_" || next === "^") {
            const bell = text.indexOf("\x07", i + 2);
            const st = text.indexOf("\x1b\\", i + 2);
            const ends = [bell === -1 ? Infinity : bell + 1, st === -1 ? Infinity : st + 2];
            const end = Math.min(...ends);
            if (end === Infinity) { pending = text.slice(i); return; }
            i = end;
          } else if (next === "7") { saved = [row, col]; i += 2; }
          else if (next === "8") { [row, col] = saved; line(row); i += 2; }
          else if (next === "(" || next === ")") i += 3;
          else i += 2;
          continue;
        }
        if (char === "\r") col = 0;
        else if (char === "\n") newline();
        else if (char === "\b") col = Math.max(0, col - 1);
        else if (char === "\t") col = Math.min(cols - 1, (Math.floor(col / 8) + 1) * 8);
        else if (char >= " " && char !== "\x7f") put(char);
        i += char.length;
      }
    }

    function render() {
      scheduled = false;
      const atBottom = view.scrollHeight - view.scrollTop - view.clientHeight < 24;
      let end = lines.length;
      while (end > 1 && lines[end - 1].length === 0) end -= 1;
      view.textContent = lines.slice(0, end).map((chars) => chars.join("").trimEnd()).join("\n");
      // Follow new output unless the reader has scrolled up.
      if (atBottom || !followed) view.scrollTop = view.scrollHeight;
      followed = true;
    }
    function schedule() {
      if (!scheduled) {
        scheduled = true;
        requestAnimationFrame(render);
      }
    }
    function decode(base64) {
      const binary = atob(base64);
      const bytes = new Uint8Array(binary.length);
      for (let i = 0; i < binary.length; i += 1) bytes[i] = binary.charCodeAt(i);
      return decoder.decode(bytes, {stream: true});
    }

    async function poll() {
      if (view.hidden || !view.isConnected) {
        polling = false;
        return;
      }
      let delay = 1000;
      try {
        const response = await fetch(`${url}?cursor=${cursor}`, {headers: {Accept: "application/json"}});
        if (response.ok) {
          const body = await response.json();
          cols = body.cols;
          rows = body.rows;
          if (body.output) {
            write(decode(body.output));
            schedule();
            delay = 50;
          }
          cursor = body.cursor;
        } else {
          delay = 5000;
        }
      } catch {
        delay = 5000;
      }
      setTimeout(poll, document.hidden ? Math.max(delay, 3000) : delay);
    }
    return {
      start() {
        followed = false;
        schedule();
        if (!polling) {
          polling = true;
          poll();
        }
      },
    };
  }

  // Process list for a running computer.
  const processInterval = 3000;

  function bytes(value) {
    if (!Number.isFinite(value)) return "–";
    const units = ["B", "KB", "MB", "GB", "TB"];
    let unit = 0;
    while (value >= 1024 && unit < units.length - 1) {
      value /= 1024;
      unit += 1;
    }
    return `${value >= 10 || unit === 0 ? Math.round(value) : value.toFixed(1)} ${units[unit]}`;
  }
  function age(seconds) {
    const minutes = Math.floor(seconds / 60);
    const days = Math.floor(minutes / 1440);
    const hours = Math.floor(minutes / 60) % 24;
    if (days) return hours ? `${days}d ${hours}h` : `${days}d`;
    if (hours) return minutes % 60 ? `${hours}h ${minutes % 60}m` : `${hours}h`;
    if (minutes) return `${minutes}m`;
    return `${seconds}s`;
  }
  function cell(row, text, className) {
    const td = row.insertCell();
    td.textContent = text;
    if (className) td.className = className;
    return td;
  }

  function processesViewer(view) {
    const url = view.dataset.processesUrl;
    const summary = view.querySelector(".computer-processes-summary");
    const body = view.querySelector("tbody");
    let polling = false;

    function render(data) {
      const used = data.memory_total - data.memory_available;
      const load = data.load.map((value) => value.toFixed(2)).join(" ");
      summary.textContent = [
        `${data.count} processes`,
        `Load ${load} on ${data.cpus} CPU${data.cpus === 1 ? "" : "s"}`,
        `Memory ${bytes(used)} of ${bytes(data.memory_total)}`,
        `Disk ${bytes(data.disk_free)} free of ${bytes(data.disk_total)}`,
      ].join(" · ");
      const rows = document.createDocumentFragment();
      for (const process of data.processes) {
        const row = document.createElement("tr");
        if (process.cpu >= 1) row.className = "computer-process--busy";
        cell(row, String(process.pid), "computer-process-number");
        cell(row, `${process.cpu.toFixed(1)}%`, "computer-process-number");
        cell(row, bytes(process.memory), "computer-process-number");
        cell(row, age(process.age), "computer-process-number");
        cell(row, process.command, "computer-process-command").title = process.command;
        rows.append(row);
      }
      body.replaceChildren(rows);
    }

    async function poll() {
      if (view.hidden || !view.isConnected) {
        polling = false;
        return;
      }
      try {
        const response = await fetch(url, {headers: {Accept: "application/json"}});
        if (response.ok) render(await response.json());
        else if (response.status === 409) {
          summary.textContent = "This computer can't report its processes.";
          polling = false;
          return;
        } else summary.textContent = "Couldn't read processes from this computer. Retrying…";
      } catch {
        summary.textContent = "Couldn't reach the server. Retrying…";
      }
      setTimeout(poll, document.hidden ? processInterval * 3 : processInterval);
    }

    return {
      start() {
        if (!polling) {
          polling = true;
          poll();
        }
      },
    };
  }

  const creators = {output: outputViewer, processes: processesViewer};
  const viewers = new WeakMap();

  function show(root, selected) {
    const panel = root.querySelector(".computer-views-panel");
    const target = selected && document.getElementById(selected.getAttribute("aria-controls"));
    for (const button of root.querySelectorAll("[data-computer-view]")) {
      button.setAttribute("aria-expanded", String(button === selected));
    }
    // Hiding a view stops its polling; views without a button stay hidden.
    for (const view of panel.querySelectorAll(".computer-view")) {
      if (view !== target) view.hidden = true;
    }
    panel.hidden = !target;
    if (!target) return;
    const opening = target.hidden;
    target.hidden = false;
    let viewer = viewers.get(target);
    if (!viewer) {
      viewer = creators[selected.dataset.computerView](target);
      viewers.set(target, viewer);
    }
    if (opening) viewer.start();
  }

  // After a refresh, reopen the view that stayed visible if its button is
  // still offered, and close it otherwise.
  function restore() {
    for (const root of document.querySelectorAll(".computer-views")) {
      const open = [...root.querySelectorAll(".computer-view")].find((view) => !view.hidden);
      const button = open && root.querySelector(`[aria-controls="${open.id}"]`);
      show(root, button || null);
    }
  }

  document.addEventListener("click", (event) => {
    const button = event.target.closest?.("[data-computer-view]");
    const root = button?.closest(".computer-views");
    if (!root) return;
    show(root, button.getAttribute("aria-expanded") === "true" ? null : button);
  });
  // Refreshes move preserved views through a detached copy, which resets
  // their scroll position. Remember where each open view was, and keep Pi
  // output that was at the bottom following new output.
  const scrolls = new Map();
  function scroller(view) {
    return view.querySelector(".computer-processes-scroll") || view;
  }
  function saveScroll() {
    scrolls.clear();
    for (const view of document.querySelectorAll(".computer-view:not([hidden])")) {
      const box = scroller(view);
      const atBottom = box.scrollHeight - box.scrollTop - box.clientHeight < 24;
      const follows = view.classList.contains("computer-output") && atBottom;
      scrolls.set(view.id, follows ? Infinity : box.scrollTop);
    }
  }
  function restoreScroll() {
    for (const [id, top] of scrolls) {
      const view = document.getElementById(id);
      if (!view || view.hidden) continue;
      const box = scroller(view);
      box.scrollTop = top === Infinity ? box.scrollHeight : top;
    }
    scrolls.clear();
  }

  // Reopen views as soon as the refreshed markup is in place. The new panel
  // arrives hidden, and waiting for htmx to settle would let the page shrink
  // for a moment and pull the reader's scroll position up.
  document.addEventListener("htmx:afterSwap", () => {
    restore();
    restoreScroll();
  });
  document.addEventListener("htmx:beforeSwap", saveScroll);
  document.addEventListener("htmx:afterSettle", restore);
})();
