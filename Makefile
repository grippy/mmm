verify:
	cargo check
	cargo clippy
	cargo test
	cargo fmt --check

fix:
	cargo clippy --fix
	cargo fmt

demo:
	cargo run -p mmm -- run shell-demo
	cargo run -p mmm -- run two-agent-pool

	