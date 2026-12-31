"""Times whole processes, the way an agent starts them. Called by run.sh."""

import platform
import shutil
import statistics
import subprocess
import sys
import threading
import time
from pathlib import Path

ROUNDS = 200
WAKEUPS = 40
LOOPS = 20
BIG_LOG_MB = 100


def percentile_95(times: list[float]) -> float:
    return statistics.quantiles(times, n=20)[-1]


def start(argv: list[str]) -> subprocess.Popen:
    return subprocess.Popen(argv, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


def run(argv: list[str]) -> float:
    """Milliseconds."""
    begin = time.perf_counter()
    code = start(argv).wait()
    took = (time.perf_counter() - begin) * 1000
    assert code == 0, f"{argv} returned {code}"
    return took


def peak_memory(argv: list[str]) -> float:
    """Megabytes. Asks `time`, because Linux counts the memory of Python for what Python starts."""
    is_mac = sys.platform == "darwin"
    flags = ["-l"] if is_mac else ["-f", "%M maximum"]
    result = subprocess.run(["/usr/bin/time", *flags, *argv], capture_output=True, text=True)
    line = next(line for line in result.stderr.splitlines() if "maximum" in line)
    # macOS counts in bytes, Linux in kilobytes.
    return int(line.split()[0]) / (1 << 20 if is_mac else 1 << 10)


def commands(runslot: str, out: Path) -> None:
    true = shutil.which("true") or "/usr/bin/true"
    slot = [runslot, "run", "--slot", "bench", "--min-free-mem", "1", "--"]
    programs = {
        "`true`, a program that does nothing": [true],
        "**`runslot status --json`**": [runslot, "status", "--json"],
        "**`runslot run --slot bench -- true`**": [*slot, true],
    }
    if flock := shutil.which("flock"):
        programs["`flock bench.lock true`"] = [flock, str(out / "bench.lock"), true]
    results: dict[str, list[float]] = {name: [] for name in programs}
    # They take turns, so that whatever else the computer does slows all of them down.
    for number in range(ROUNDS + 5):
        for name, argv in programs.items():
            result = run(argv)
            # The first ones read the programs from disk.
            if number >= 5:
                results[name].append(result)
    print("| Command | Fastest | Median | 95th percentile | Peak memory |")
    print("| --- | ---: | ---: | ---: | ---: |")
    for name, times in results.items():
        memory = max(peak_memory(programs[name]) for _ in range(5))
        numbers = f"{min(times):.1f} ms | {statistics.median(times):.1f} ms"
        print(f"| {name} | {numbers} | {percentile_95(times):.1f} ms | {memory:.1f} MB |")


def wakeup(argv: list[str], log: Path, pause: float) -> float:
    """Milliseconds from writing the line until the program has ended."""
    log.write_text("compiling\n")
    child = start(argv)
    time.sleep(pause)
    assert child.poll() is None, "it did not wait"
    with log.open("a") as file:
        begin = time.perf_counter()
        file.write("BUILD DONE\n")
        file.flush()
        child.wait()
    return (time.perf_counter() - begin) * 1000


def wakeups(runslot: str, out: Path) -> None:
    log = out / "build.log"
    wait = [runslot, "wait", "--file", str(log), "--contains", "BUILD DONE", "--timeout", "60"]
    native = [wakeup(wait, log, 0.1) for _ in range(WAKEUPS)]
    # The loops run at the same time, each with a file and a moment of its own.
    polled: list[float] = []

    def poll(number: int) -> None:
        log = out / f"polled-{number}.log"
        loop = 'until grep -q "BUILD DONE" "$1"; do sleep 5; done'
        polled.append(wakeup(["/bin/sh", "-c", loop, "sh", str(log)], log, 1 + number * 0.25))

    threads = [threading.Thread(target=poll, args=(number,)) for number in range(LOOPS)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    print("| From the line in the log to the end of the wait | Fastest | Median | Slowest |")
    print("| --- | ---: | ---: | ---: |")
    for name, times in {
        "**`runslot wait --file build.log --contains 'BUILD DONE'`**": native,
        "`until grep -q 'BUILD DONE' build.log; do sleep 5; done`": polled,
    }.items():
        numbers = [min(times), statistics.median(times), max(times)]
        print(f"| {name} | " + " | ".join(f"{number:,.1f} ms" for number in numbers) + " |")


def big_log(runslot: str, out: Path) -> str:
    log = out / "big.log"
    line = b"   Compiling something v1.2.3 with a line of ordinary length in the log\n"
    with log.open("wb") as file:
        for _ in range(BIG_LOG_MB):
            file.write(line * (1_000_000 // len(line)))
        file.write(b"BUILD DONE\n")
    argv = [runslot, "wait", "--file", str(log), "--contains", "BUILD DONE"]
    took, memory = min(run(argv) for _ in range(5)), peak_memory(argv)
    return f"- A log of {BIG_LOG_MB} MB with the text at its end: {took:.0f} ms, {memory:.1f} MB of memory"


def main() -> None:
    runslot, out = sys.argv[1], Path(sys.argv[2])
    commands(runslot, out)
    print()
    wakeups(runslot, out)
    print()
    print(big_log(runslot, out))
    size = Path(runslot).stat().st_size / 1000
    version = subprocess.run([runslot, "--version"], capture_output=True, text=True).stdout.strip()
    print(f"- Program: {size:,.0f} KB, {version}, {platform.system()} {platform.machine()}")


main()
