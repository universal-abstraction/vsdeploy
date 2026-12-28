VSDEPLOY_CARGO_HOME ?= $(CURDIR)/.cargo-home
export CARGO_HOME := $(VSDEPLOY_CARGO_HOME)

.PHONY: check verify test lint deny advisories build archive vm-binaries vm-base vm-test vm-examples vm-features vm-recovery vm-compatibility vm-experiment-a1 vm-experiment-a1b

VSDEPLOY_VM_IMAGE ?= $(CURDIR)/.out/vm-images/debian-13-genericcloud-amd64.qcow2
VSDEPLOY_VM_BASE_DIR ?= $(CURDIR)/.out/vm-bases/debian13
VSDEPLOY_VM_ACCEL ?= auto
# The native suites run the binaries a release ships: static, for this target
# (D39), so neither the build host's C library nor its glibc version matters.
VSDEPLOY_VM_TARGET ?= x86_64-unknown-linux-musl
VM_VSD := $(CURDIR)/target/$(VSDEPLOY_VM_TARGET)/release/vsd

# cargo-deny from PATH, else the one `cargo install` put into CARGO_HOME.
CARGO_DENY ?= $(shell command -v cargo-deny || echo "$(CARGO_HOME)/bin/cargo-deny")

check: lint deny test

# The native stages of docs/native-testing.md, each on its own clone; every
# suite runs even when an earlier one failed, and verify fails if any did.
verify: check
	@failed=; \
	for suite in vm-test vm-examples vm-features vm-recovery; do \
		$(MAKE) --no-print-directory $$suite || failed="$$failed $$suite"; \
	done; \
	if [ -n "$$failed" ]; then echo "verify: failed:$$failed" >&2; exit 1; fi

test:
	cargo test --workspace --locked --offline
	cargo build --locked --offline -p vsdeploy-cli
	uv run --offline python -m unittest discover -s scripts
	@for sums in fixtures/compatibility/*/SHA256SUMS; do \
		[ -e "$$sums" ] || continue; \
		(cd "$$(dirname "$$sums")" && sha256sum --quiet --strict -c SHA256SUMS) || exit 1; \
	done

lint:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --locked --offline -- -D warnings
	uv run --offline ruff check scripts examples
	uv run --offline ruff format --check scripts examples

# Licenses, sources and duplicate crates of the dependencies (deny.toml), offline.
deny:
	@test -x "$(CARGO_DENY)" || { echo "make deny: cargo-deny is not installed; see docs/development.md" >&2; exit 1; }
	"$(CARGO_DENY)" --offline check licenses bans sources

# Known advisories of the dependencies; fetches the RustSec database. Run
# before a release and when the lock file changes.
advisories:
	@test -x "$(CARGO_DENY)" || { echo "make advisories: cargo-deny is not installed; see docs/development.md" >&2; exit 1; }
	"$(CARGO_DENY)" check advisories

build:
	./scripts/build_release.sh --offline

# The release archive of D39 (static binaries, install.sh) under .out/release/;
# needs the musl target and musl-gcc (docs/development.md). Publishes nothing.
archive:
	./scripts/build_archive.sh --offline

# The static release binaries the native suites run, built as the archive
# builds them; refused if either is not statically linked.
vm-binaries:
	./scripts/build_release.sh --offline --target "$(VSDEPLOY_VM_TARGET)"
	@for binary in vsd vsd-server; do \
		file -b "$(dir $(VM_VSD))$$binary" | grep -q static || \
			{ echo "vm-binaries: $$binary is not statically linked" >&2; exit 1; }; \
	done

vm-base:
	uv run --offline python scripts/local_vm.py --disposable --prepare-base --image "$(VSDEPLOY_VM_IMAGE)" --sha512 "$(VSDEPLOY_VM_IMAGE_SHA512)" --directory "$(VSDEPLOY_VM_BASE_DIR)" --accel "$(VSDEPLOY_VM_ACCEL)"

# The operation families (Releases, Installations and configuration, deploy)
# on a new clone of the frozen base.
vm-test: vm-binaries
	uv run --offline python scripts/local_vm.py --disposable --suite lifecycle --base "$(VSDEPLOY_VM_BASE_DIR)" --vsd "$(VM_VSD)" --accel "$(VSDEPLOY_VM_ACCEL)"

# Every scaffold template deployed, updated and rolled back as the guide
# describes (docs/guide/), on a new clone of the frozen base.
vm-examples: vm-binaries
	uv run --offline python scripts/local_vm.py --disposable --suite examples --base "$(VSDEPLOY_VM_BASE_DIR)" --vsd "$(VM_VSD)" --accel "$(VSDEPLOY_VM_ACCEL)"

# The feature checks F1-F21 of docs/native-testing.md on a new clone of the
# frozen base.
vm-features: vm-binaries
	uv run --offline python scripts/local_vm.py --disposable --suite features --base "$(VSDEPLOY_VM_BASE_DIR)" --vsd "$(VM_VSD)" --accel "$(VSDEPLOY_VM_ACCEL)"

# What the guide says to do after something went wrong: an edited unit, a
# failed job, a rollback, a slow recovery, a lost server.
vm-recovery: vm-binaries
	uv run --offline python scripts/local_vm.py --disposable --suite recovery --base "$(VSDEPLOY_VM_BASE_DIR)" --vsd "$(VM_VSD)" --accel "$(VSDEPLOY_VM_ACCEL)"

# Rehearse the compatibility fixture on a new clone of the frozen base.
vm-compatibility: vm-binaries
	uv run --offline python scripts/local_vm.py --disposable --suite compatibility --base "$(VSDEPLOY_VM_BASE_DIR)" --vsd "$(VM_VSD)" --accel "$(VSDEPLOY_VM_ACCEL)"

# Experiment A1 (docs/architecture.md) on a new clone of the frozen base.
vm-experiment-a1:
	uv run --offline python scripts/local_vm.py --disposable --experiment a1 --base "$(VSDEPLOY_VM_BASE_DIR)" --accel "$(VSDEPLOY_VM_ACCEL)"

# Experiment A1b: follow-ups to A1 (linger, KillExcludeUsers, StopIdleSessionSec, atd).
vm-experiment-a1b:
	uv run --offline python scripts/local_vm.py --disposable --experiment a1b --base "$(VSDEPLOY_VM_BASE_DIR)" --accel "$(VSDEPLOY_VM_ACCEL)"
