.PHONY: build web dev check test docs agent

# The whole program, with the web inside: target/release/cubel
build: web
	cargo build --release

web: web/panel/node_modules
	cd web/panel && npm run proto && npm run build

web/panel/node_modules: web/panel/package-lock.json
	cd web/panel && npm ci
	@touch $@

# The web on http://localhost:5173, which is made again at each change. The
# panel has to be running on port 8080: cargo run
dev: web/panel/node_modules
	cd web/panel && npm run proto && npm run dev

# What CI looks at
check:
	cd web/panel && npm run lint && npm run check
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --locked -- -D warnings
	cargo test --workspace --locked

# With real servers, in rootless Podman. It downloads several GB.
test:
	cargo test --test podman -- --ignored --nocapture

agent:
	agent/build.sh

docs:
	cd docs/cubel && npm install && npm run dev
