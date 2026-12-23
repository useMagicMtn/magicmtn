"""Print processes, load, memory, and disk for the dashboard as JSON."""
import json
import os
import time

SAMPLE_SECONDS = 0.5
PROCESS_LIMIT = 30
COMMAND_LIMIT = 160


def processes():
    """Map each pid to its (cpu ticks, start ticks, resident pages)."""
    result = {}
    for pid in os.listdir('/proc'):
        if not pid.isdigit():
            continue
        try:
            with open(f'/proc/{pid}/stat') as file:
                stat = file.read()
            # The command name may contain spaces, so fields start after its ')'.
            fields = stat[stat.rfind(')') + 2:].split()
            utime, stime = int(fields[11]), int(fields[12])
            result[int(pid)] = (utime + stime, int(fields[19]), int(fields[21]))
        except (OSError, IndexError, ValueError):
            pass
    return result


def total_ticks():
    with open('/proc/stat') as file:
        return sum(map(int, file.readline().split()[1:]))


def command(pid):
    with open(f'/proc/{pid}/cmdline', 'rb') as file:
        text = file.read().replace(b'\0', b' ').decode(errors='replace').strip()
    if text:
        return text
    try:
        with open(f'/proc/{pid}/comm') as file:
            return '[' + file.read().strip() + ']'
    except OSError:
        return '?'


def memory():
    values = {}
    with open('/proc/meminfo') as file:
        for line in file:
            key, value = line.split(':', 1)
            values[key] = int(value.split()[0]) * 1024
    return values


def main():
    before, ticks_before = processes(), total_ticks()
    time.sleep(SAMPLE_SECONDS)
    after, ticks_after = processes(), total_ticks()
    elapsed = max(ticks_after - ticks_before, 1)
    cpus = os.cpu_count() or 1
    hertz = os.sysconf('SC_CLK_TCK')
    page_size = os.sysconf('SC_PAGE_SIZE')
    with open('/proc/uptime') as file:
        uptime = float(file.read().split()[0])
    me = os.getpid()

    rows = []
    for pid, (cpu, start, resident) in after.items():
        if pid == me:
            continue
        try:
            text = command(pid)
        except OSError:
            continue
        previous = before.get(pid, (cpu,))[0]
        rows.append({
            'pid': pid,
            'cpu': round(100 * cpus * (cpu - previous) / elapsed, 1),
            'memory': resident * page_size,
            'age': max(0, int(uptime - start / hertz)),
            'command': text[:COMMAND_LIMIT],
        })
    rows.sort(key=lambda row: (-row['cpu'], -row['memory']))

    meminfo = memory()
    disk = os.statvfs('/')
    print(json.dumps({
        'count': len(rows),
        'processes': rows[:PROCESS_LIMIT],
        'load': os.getloadavg(),
        'cpus': cpus,
        'memory_total': meminfo.get('MemTotal'),
        'memory_available': meminfo.get('MemAvailable'),
        'disk_total': disk.f_blocks * disk.f_frsize,
        'disk_free': disk.f_bavail * disk.f_frsize,
    }))


main()
