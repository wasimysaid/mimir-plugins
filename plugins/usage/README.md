# Usage dashboard example

This TUI-only SDK plugin registers `/usage [session|global]`, publishes a live inline dashboard, and demonstrates tab selection, refresh, dismiss, and explicit inert snapshot saving.

Usage access is denied by default. Grant only the scope you intend in `settings.json`:

```json
{
  "plugins": {
    "dev.mimir.usage": {
      "usage": "current_session"
    }
  }
}
```

Use `"global"` only when the plugin should read all-project aggregate totals. Neither grant exposes raw prompts, paths, records, or session identifiers.
