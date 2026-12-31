# Development tasks.
default:
    @just --list

#[ Documentation ]

# Generate and update all derived documentation across the workspace.
docs:
    tomet export .
    tomet format -i .

# Check that all documents parse, format cleanly, and match export targets.
docs-check:
    tomet check .
    tomet format --check .
    tomet export --check .
    @if [ -f .writ.tmt ] && command -v twrit >/dev/null 2>&1; then \
        twrit check .; \
    fi

#[ Development ]

# Fast check for pure logic crates without building Slint UI or full binary.
check-fast:
    cargo check -p mumeum-fs -p mumeum-selection -p mumeum-explorer -p mumeum-preview -p mumeum-properties

# Fast test for pure logic crates without compiling Slint UI.
test-fast:
    cargo test -p mumeum-fs -p mumeum-selection -p mumeum-explorer -p mumeum-preview -p mumeum-properties

#[ Build & Distribution ]

# Build the Linux release binary into `dist/linux/`.
dist-linux:
    cargo build --release -p mumeum
    mkdir -p dist/linux
    cp -f target/release/mumeum dist/linux/
