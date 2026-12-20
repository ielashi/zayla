start:
  cargo run --release -p zayla-cli -- serve

# Run Biome lint and TypeScript typecheck
lint:
  bun run lint
  bun run typecheck
