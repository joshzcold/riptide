---
name: cef-upstream
description: Use when a CEF version bump (usually the bot's `deps/cef-*` PR) breaks riptide's e2e tests or behaviour, and when building CEF from source to prove or fix an upstream CEF bug. Covers triaging the bump down to the Chromium API change, holding the riptide PR, building CEF and ceftests on Linux with the pitfalls that cost hours (allocator crash, GOROOT, HTTP 429, memory), writing a ceftests test that fails without the fix, and CEF's commit and PR rules.
---

# CEF bump breakages and upstream fixes

CEF lives in its own checkout outside this repo. Nothing here changes riptide's code unless the breakage turns out to be riptide's fault.

## 1. Triage the bump

1. Find the failing e2e tests in the PR's checks and run them locally (see the local-testing skill). Note the exact symptom, such as "results come back but the page never scrolls".
2. Find the CEF API riptide calls on that path (`crates/rt-cef/src/`) and the CEF code behind it (`libcef/browser/...`).
3. Diff the Chromium API that CEF code calls between the old and new Chromium versions. A common cause is a new parameter added before an existing defaulted one: CEF's old call still compiles, but its last argument now binds to the new parameter. That's what broke `Find()` in CEF 158 (chromiumembedded/cef#4372).
4. Search CEF issues for the symptom. Comment on an existing issue with the platform, versions and a short repro, or file one.
5. Hold the riptide bump PR with a comment linking the upstream issue. Don't add workarounds to riptide for a CEF regression unless the user asks.

## 2. Build CEF and ceftests (Linux)

Budget roughly 70 GB of disk and several hours. Check `free -g` and `df -h` first, and tell the user before starting.

- **Branch:** build a release branch, such as `--branch=8127`, rather than master. Master can trail on a Chromium revision with unrelated breakage.
- **Checkout:** use `automate-git.py` with `--no-build`. If `gclient sync` fails with HTTP 429 from googlesource, rerun it with `-j 4`. If it fails with "local changes" or ref-lock errors, add `--reset --force`.
- **GN_DEFINES:**
  ```
  use_sysroot=true symbol_level=0 is_cfi=false use_thin_lto=false use_partition_alloc_as_malloc=false enable_backup_ref_ptr_support=false
  ```
  The two allocator settings copy what CEF's official Linux builds use (`cef/tools/gn_args.py`). Without them, every browser test crashes with `PA_NOTREACHED()` in `partition_address_space_internal.h`. Regenerate the build files with `cef/cef_create_projects.sh`.
- **Build:**
  ```
  env -u GOROOT -u GOPATH autoninja -j 8 -C out/Release_GN_x64 ceftests chrome_sandbox
  ```
  A system `GOROOT` breaks Dawn's Go generator ("version go1.x does not match go tool version"). Using more than 8 jobs can trigger Claude Code's low-memory kill. In a background command, record the real exit code with `cmd; echo "exit $?"`, because `cmd; echo done` always reports success.
- **Run tests:**
  ```
  env -u LD_LIBRARY_PATH -u LIBVA_DRIVERS_PATH -u LIBGL_DRIVERS_PATH -u __EGL_VENDOR_LIBRARY_FILENAMES \
    xvfb-run -a -s "-screen 0 1280x1024x24" ./ceftests --no-sandbox --gtest_filter='Suite.*'
  ```
  Clear Nix-provided graphics variables so they don't mix with the bundled libraries. Stop only the Xvfb you started.

After a source edit, rebuilding the same targets takes seconds to minutes.

## 3. Prove the fix with a test

- CEF requires a unit test that would have caught the bug. Add it to the matching `tests/ceftests/*_unittest.cc`, next to the existing handlers.
- Call the API with the arguments riptide actually uses. For example, `Find(..., findNext=false)` only counts matches and never scrolls, so a scroll test built on it can't pass.
- Wait for the result instead of checking after a fixed number of frames. Poll in JavaScript until the condition holds or a timeout passes, and report the value through `document.title` and `OnTitleChange`.
- Run the suite without the fix (the new test fails, the rest pass), then with it (all pass). Keep both outputs for the PR.
- Format the changed files with depot_tools `clang-format --style=file`.

## 4. Commit and PR to CEF

- Target `master`. Cherry-pick onto `origin/master` if you built a release branch, and say in the PR which branch was built and tested.
- Commit summary: `Fix <behaviour> (fixes #N)`, optionally with an area prefix (`tests:`, `linux:`, ...). Keep every line within 72 columns. Reference identifiers in the body as `|name|`.
- Add the `Assisted-by: Claude Code` trailer, which is CEF's AI_POLICY.md format, instead of a Co-Authored-By line.
- In the PR body, report the without-fix and with-fix results in the past tense.
- The commit author email appears on a public PR. Tell the user which address it uses before pushing.
- Show the user the diff, commit message and PR text, and fork, push or open the PR only when they say so.
- Maintainers may land their own fix instead. When that happens, watch for the CEF release that includes it, then update or replace the riptide bump PR.
