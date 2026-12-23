// Process list for a running computer. Each click takes one sample.
(() => {
  const root = document.querySelector(".computer-processes");
  if (!root) return;
  const button = root.querySelector("button");
  const summary = root.querySelector(".computer-processes-summary");
  const table = root.querySelector(".computer-processes-scroll");
  const body = root.querySelector("tbody");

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

  async function load() {
    button.disabled = true;
    summary.textContent = "Reading processes…";
    try {
      const response = await fetch(root.dataset.processesUrl, {headers: {Accept: "application/json"}});
      if (response.ok) {
        render(await response.json());
        table.hidden = false;
        button.textContent = "Refresh";
      } else if (response.status === 409) {
        body.replaceChildren();
        table.hidden = true;
        summary.textContent = "This computer can't report its processes.";
      } else {
        summary.textContent = "Couldn't read processes from this computer.";
      }
    } catch {
      summary.textContent = "Couldn't reach the server.";
    } finally {
      button.disabled = false;
    }
  }

  button.addEventListener("click", load);
})();
