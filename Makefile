.PHONY: ci validate-deploy validate-nix test-nix lint-rust fmt-rust test-rust test-rust-integration test-storage-maintenance test-workspace-tools lint-ts typecheck-ts test-ts e2e e2e-install screenshots

ci: validate-deploy lint-rust fmt-rust test-rust test-storage-maintenance test-workspace-tools lint-ts typecheck-ts test-ts

validate-deploy:
	# Every binary CI builds for an image must actually be copied into it.
	# The Dockerfiles list binaries explicitly, so declaring one in platform.yml
	# and forgetting the COPY yields an image that builds, deploys, and then
	# fails at runtime with "No such file or directory".
	@for entry in $$(sed -n 's/^ *- { bin: \([a-z-]*\), image: \([a-z-]*\) }.*/\1:\2/p' platform.yml); do \
	  bin=$${entry%%:*}; image=$${entry##*:}; \
	  dockerfile=$$(case $$image in backend) echo backend/Dockerfile;; *) echo $$image/Dockerfile;; esac); \
	  grep -q "^COPY dist/$$bin " $$dockerfile \
	    || { echo "$$dockerfile never copies $$bin, which platform.yml builds for it"; exit 1; }; \
	done
	# The devenv image duplicates the PTY-facing assets from backend/ because
	# CI builds each image from its own directory. Byte-identical or the build
	# fails: drift here means PTYs behave differently per toolset image.
	@for f in bin/sulion-agent bin/cl bin/co bin/sulion-agy bin/docker bin/docker-compose bin/with-cred bin/sulion-retrieve bin/sulion-code bin/cargo bin/rust-analyzer hooks/session-start.sh hooks/activity-hook.sh entrypoint.sh docs/toolset.md; do \
	  cmp -s backend/$$f devenv/$$f \
	    || { echo "devenv/$$f drifted from backend/$$f"; exit 1; }; \
	done
#   The dedicated overlay asserts that node, ingester and code-intel carry no
#   AWS_* variable and no enrollment wrapper. An identity is issued to a
#   declared workload of the TrueNAS site, and those three run on the
#   dedicated host; they receive what they need over the node channel
#   instead. Empty rather than absent is what the delivered values assert,
#   because Compose has to interpolate the key for the delivered env file to
#   have somewhere to land.
#
#   Each overlay below asserts `.services["node-tunnel"] == null`. The service
#   is long gone; the assertion stays because its absence is the invariant, not
#   an accident — node traffic is LAN-confined and TLS-terminated in-process,
#   with no kernel tunnel and no elevated privileges anywhere. A reintroduced
#   tunnel service should fail the build rather than quietly work.
	docker compose --env-file deploy/compose.validate.env -f compose.yaml config --quiet
	docker compose --env-file deploy/compose.validate.env -f deploy/compose.truenas-standalone.yaml config --quiet
	docker compose --env-file deploy/compose.validate.env -f compose.yaml -f deploy/compose.standalone.yaml config --quiet
	docker compose --env-file deploy/compose.validate.env -f compose.yaml -f deploy/compose.dedicated.yaml config --quiet
	test "$$(docker compose --env-file deploy/compose.validate.env -f compose.yaml config --services | sort | xargs)" = "backend broker frontend retrieval"
	test "$$(docker compose --env-file deploy/compose.validate.env -f deploy/compose.truenas-standalone.yaml config --services | sort | xargs)" = "backend broker code-intel frontend retrieval runner"
	test "$$(docker compose --env-file deploy/compose.validate.env -f compose.yaml -f deploy/compose.standalone.yaml config --services | sort | xargs)" = "backend broker code-intel frontend retrieval runner"
	test "$$(docker compose --env-file deploy/compose.validate.env -f compose.yaml -f deploy/compose.dedicated.yaml config --services | sort | xargs)" = "code-intel ingester node"
	docker compose --env-file deploy/compose.validate.env -f compose.yaml config --format json | jq -e '.services.backend.image == "ghcr.io/chris-arsenault/sulion/backend:test" and .services.backend.environment.SULION_DEPLOYMENT_ROLE == "control-plane" and .services.backend.environment.SULION_NODE_TRANSPORT == "remote" and .services.backend.environment.SULION_DOCKER_MODE == "none" and .services.backend.environment.SULION_NODE_LAN_CIDR == "192.168.66.0/24" and .services.backend.environment.SULION_NODE_TRUSTED_PROXY_CIDR == null and (.services.backend.volumes // []) == [] and (.services.backend.ports | length) == 1 and .services.backend.ports[0].target == 8085 and .services.backend.ports[0].published == "30081" and .services.backend.ports[0].host_ip == "192.168.66.3" and .services.backend.environment.SULION_NODE_LISTEN == "0.0.0.0:8085" and .services.backend.environment.SULION_NODE_TLS_SAN == "192.168.66.3" and (.services.backend.cap_add // []) == [] and (.services.frontend.ports | length) == 1 and .services.frontend.ports[0].target == 80 and .services["code-intel"] == null and .services.runner == null and .services.frontend.environment.SULION_UPLOAD_BUCKET == .services.backend.environment.SULION_UPLOAD_BUCKET and .services.frontend.environment.SULION_UPLOAD_BUCKET == "fixture-bucket" and .services.frontend.environment.AWS_REGION == .services.backend.environment.AWS_REGION and .services.frontend.environment.SULION_UPLOAD_STORAGE_ORIGIN == null and .services.backend.environment.SULION_AUTH_ISSUER_URL == "https://issuer.example" and .services.backend.environment.SULION_AUTH_CLIENT_ID == "test" and .services.backend.environment.SULION_AUTH_MODE == null and .services["node-tunnel"] == null'
	docker compose --env-file deploy/compose.validate.env -f deploy/compose.truenas-standalone.yaml config --format json | jq -e '.services.backend.environment.SULION_DEPLOYMENT_ROLE == "standalone" and .services.backend.environment.SULION_NODE_TRANSPORT == "loopback" and .services.backend.environment.SULION_DOCKER_MODE == "brokered" and .services.backend.environment.SULION_SECRET_BROKER_REGISTRATION_TOKEN == null and .services.backend.environment.AWS_RA_BACKEND_SECRET_SULION_SECRET_BROKER_REGISTRATION_TOKEN == "/ahara/sulion/secret-broker-registration-token" and any(.services.backend.volumes[]; .target == "/home/sulion") and all(.services.backend.ports[]; .target != 8080) and .services["code-intel"].profiles == null and .services["code-intel"].environment.AWS_RA_CODE_INTEL_SECRET_SULION_DB_URL == "/ahara/truenas-db/sulion/app/url" and .services["code-intel"].environment.SULION_DB_URL == null and .services.runner.profiles == null and .services["node-tunnel"] == null'
	docker compose --env-file deploy/compose.validate.env -f compose.yaml -f deploy/compose.dedicated.yaml config --format json | jq -e '.services.backend == null and .services.broker == null and .services.retrieval == null and .services.frontend == null and .services.runner == null and .services.node.user == "root" and .services.node.network_mode == "host" and .services.node.environment.SULION_NODE_CONTROL_URL == "wss://192.168.66.3:30081/ws/nodes" and .services.node.environment.SULION_NODE_DELIVERED_CONFIG_PATH == "/var/lib/sulion-node/delivered.env" and .services.node.environment.SULION_CONTROL_TLS_CA == "/run/sulion/control-tls.pem" and .services.node.environment.SULION_DOCKER_MODE == "direct" and .services.node.environment.SULION_NODE_RUN_USER == "sulion" and .services.node.environment.SULION_SECRET_BROKER_URL == "https://192.168.66.3:30081/broker" and .services.node.environment.SULION_RETRIEVAL_URL == "https://192.168.66.3:30081/retrieval" and (.services.node.environment | to_entries | map(select(.value | type == "string" and contains("ahara.io"))) | length) == 0 and (.services.node.environment | keys | map(select(startswith("AWS_"))) | length) == 0 and (.services.ingester.environment | keys | map(select(startswith("AWS_"))) | length) == 0 and (.services["code-intel"].environment | keys | map(select(startswith("AWS_"))) | length) == 0 and (.services.node.entrypoint | index("/usr/local/bin/truenas-roles-anywhere-bootstrap")) == null and (.services.ingester.entrypoint | index("/usr/local/bin/truenas-roles-anywhere-bootstrap")) == null and (.services["code-intel"].entrypoint | index("/usr/local/bin/truenas-roles-anywhere-bootstrap")) == null and .services.node.environment.SULION_SECRET_BROKER_REGISTRATION_TOKEN == "" and .services.ingester.environment.SULION_DB_URL == "" and  .services.node.environment.DOCKER_HOST == "unix:///var/run/docker.sock" and .services.node.environment.HOME == "/home/sulion" and .services.node.environment.SULION_REPOS_ROOT == "/home/sulion/repos" and any(.services.node.volumes[]; .source == "/home/sulion" and .target == "/home/sulion") and any(.services.node.volumes[]; .source == "/var/run/docker.sock" and .target == "/var/run/docker.sock") and .services.ingester.network_mode == "host" and .services.ingester.environment.HOME == "/home/sulion" and all(.services.ingester.volumes[]; .target != "/home/sulion/repos" and .target != "/home/sulion/workspaces") and .services["code-intel"].environment.SULION_CODE_INTEL_ALLOWED_ROOTS == "/home/sulion/repos,/home/sulion/workspaces" and any(.services["code-intel"].volumes[]; .source == "/home/sulion/repos" and .target == "/home/sulion/repos") and any(.services["code-intel"].volumes[]; .source == "/home/sulion/workspaces" and .target == "/home/sulion/workspaces") and .networks.sulion.driver_opts."com.docker.network.bridge.name" == "sulion0" and .services["node-tunnel"] == null'

validate-nix:
	docker build --target evaluate -f nix/Dockerfile.check -t sulion-nix-evaluate:test .

test-nix:
	docker build --target test -f nix/Dockerfile.check -t sulion-nix-vm:test .

lint-rust:
	cd backend && cargo clippy --release -- -D warnings -W clippy::cognitive_complexity
	cd backend && cargo test --release --test structure_lint

fmt-rust:
	cd backend && cargo fmt -- --check

test-rust:
	cd backend && cargo test --release --lib --bins
	cd backend && cargo test --release --doc

test-rust-integration:
	./scripts/run-backend-integration-tests.sh

test-storage-maintenance:
	python3 -B -m unittest discover -s backend/tests -p 'test_storage_maintenance.py'

test-workspace-tools:
	cd backend/tests && python3 -B -m unittest test_artifact_cli test_job_events test_prepare_edit test_profile_read

lint-ts:
	cd frontend && pnpm exec eslint .

typecheck-ts:
	cd frontend && pnpm exec tsc --noEmit

test-ts:
	cd frontend && pnpm exec vitest run

e2e:
	cd frontend && pnpm exec playwright test

e2e-install:
	cd frontend && pnpm exec playwright install chromium

screenshots:
	cd frontend && SULION_SCREENSHOT_TOUR=1 pnpm exec playwright test 99-tour.spec.ts
	python3 scripts/crop_screenshots.py
