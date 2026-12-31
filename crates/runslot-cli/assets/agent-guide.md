## Heavy commands

Other agents work on this computer too. `runslot` makes heavy commands take turns, so that they do not run out of memory together:

```sh
runslot run --timeout 900 -- cargo test
```

- Run every build, test suite and other heavy command through `runslot run`. It waits for its turn and for enough memory. Output and exit code are the command's own.
- Exit code 75 means that something else was in the way for too long and that the command did not run. The message says what it was. Try again later. Do not end the other process, and do not use `--no-slot` or another `--slot` to get around it.
- Exit code 124 means that the time limit was reached. The command and everything it started have been stopped.
- Everything after `--` is one program with its arguments. For pipes or `&&`, use `-- sh -c '...'`.
- Never poll a log with `sleep`. This returns as soon as one of the texts is written: `runslot wait --file build.log --contains 'BUILD SUCCEEDED' --contains 'BUILD FAILED' --timeout 900`
- For something that you need for longer than one command, such as an emulator or a test database, take a lease. `runslot lease acquire emulator --pid $PPID` prints an id, and `runslot lease release <id>` gives it back. With `--pid $PPID`, the lease ends with you and not with the shell.
- For an iOS simulator, `runslot sim lease --pid $PPID` boots one if necessary and prints its UDID. `runslot sim release <udid>` when you are done.
- `runslot status` shows who holds what, and how much memory is available.
