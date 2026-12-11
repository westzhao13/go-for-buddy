# Proxy parity fixture

`run_diff.py` compares the built GoForBuddy proxy with the legacy Python bridge at:

```
~/.local/share/opencode-go-bridge/bridge.py
```

This external fixture is intentionally not bundled: it is the deployed rollback artifact being compared, not production source for Go for Buddy. The Swift-side unit and parity tests run without it.
