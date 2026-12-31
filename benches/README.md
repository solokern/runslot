# Benchmark

`benches/run.sh` prints the tables in the main README. It takes about 40 seconds, needs Python 3 and no network, and uses a home folder of its own.

## Method

- **Whole processes.** Every number includes starting the program, because that is how an agent uses it. `true`, a program that does nothing, shows how much of it is the system.
- **Taking turns.** The commands of the first table run one after the other, 200 rounds, so that whatever else the computer does slows all of them down. If `flock` is installed, it takes part.
- **Waking up.** A program is waiting for a line in a log. The time runs from the moment before the line is written until the waiting program has ended. 40 times for `runslot wait`, with the wait well under way. The loop with `sleep 5` runs 20 times, each time with a different moment for the line, because how long it takes only depends on when that is. On Linux, about 4 ms of each wait are the kernel clearing away the `inotify` handle after `runslot` has found the line.
- **Memory** is the maximum resident size of the process, or of its largest child, as `/usr/bin/time` reports it.
- **The large log** has 100 MB of ordinary lines, and the text at the very end.

Medians are the numbers to compare. The fastest runs show what is possible on an idle computer, and the 95th percentile how much other programs disturb.
