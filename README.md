$macro.generated\_by(self::path)

# Mumeum

A local-first multi-functional file explorer and media browser, built with Slint and [Origiri Frameworks](https://github.com/origiri-dev/origiri-frameworks).

## Workspace layout

- `apps/desktop` -- Desktop Slint application (`mumeum` binary) integrating explorer and media preview.
- `crates/fs` -- Local filesystem abstractions, directory listing, file operations, and watchers.
- `crates/selection` -- Selection model for grids and trees (click, range, marquee).
- `features/explorer` -- Explorer model, navigation history, places/bookmarks, tree state, and Slint view.
- `features/preview` -- Media kind detection, metadata description, and Slint preview view.
- `features/properties` -- Properties pane model and Slint view.

## Development

```sh
nix develop
cargo run -p mumeum
cargo test --workspace
```

## License

MIT -- see `LICENSE`.

