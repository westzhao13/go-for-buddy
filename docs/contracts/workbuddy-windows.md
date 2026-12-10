# WorkBuddy Windows Spike (Phase 0 Gate)

Status: **PENDING - requires a real Windows 10/11 machine.** The WorkBuddy writer is not implemented until this gate returns PASS.

## Why This Blocks

The entire product value on Windows depends on WorkBuddy reading the models file we write. The macOS path (`~/.workbuddy/models.json`) cannot be assumed to hold on Windows.

## Observed On macOS (2026-12-10)

Go for Buddy wrote `{"models":[...]}` at 20:59; one minute later WorkBuddy normalized the same file to a **top-level array** `[...]`, keeping every entry field (including our `providerId`) unchanged. The writer must therefore accept both shapes, preserve whichever shape is on disk, and this spike must record which shape the Windows build actually uses.

## Candidate Path

`%USERPROFILE%\.workbuddy\models.json`

## Verification Steps

1. Install WorkBuddy on Windows 10 or 11.
2. Run the probe below and record every path that exists.
3. Open WorkBuddy, add any custom model, and check which file changes.
4. Confirm the file shape on Windows: either `{"models":[...]}` or the top-level array `[...]`, with fields `id`, `name`, `vendor`, `apiKey`, `url`, `supportsToolCall`, `supportsImages` (a `providerId` field is ours to add).
5. Hand-edit that file to add one obvious test model, save, and confirm WorkBuddy picks it up without a full app restart (hot reload).
6. Send one streaming chat completion through the test model against a mock upstream.

## PowerShell Probe

```powershell
$candidates = @(
  "$env:USERPROFILE\.workbuddy\models.json",
  "$env:USERPROFILE\.codebuddy\models.json",
  "$env:APPDATA\WorkBuddy\models.json",
  "$env:LOCALAPPDATA\WorkBuddy\models.json"
)
foreach ($p in $candidates) {
  if (Test-Path $p) { Write-Output "EXISTS: $p"; Get-Item $p | Select-Object FullName,Length,LastWriteTime }
  else { Write-Output "missing: $p" }
}
```

## Pass / Fail

- **PASS**: exact path confirmed, JSON shape confirmed, hot reload confirmed. Record evidence (path output, file excerpt, screenshot) in this document and unblock Phase 3.
- **FAIL**: WorkBuddy uses an incompatible location or format, or does not reload. Stop the Windows plan and reassess; do not ship a writer that only satisfies its own tests.

## Evidence

To fill in on the Windows machine:

- [ ] Probe output
- [ ] Confirmed config path
- [ ] File shape excerpt
- [ ] Hot reload observation
- [ ] Streaming chat observation
