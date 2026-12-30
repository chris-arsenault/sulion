{ nixpkgs, system }:
let
  pkgs = nixpkgs.legacyPackages.${system};
in
pkgs.testers.runNixOSTest {
  name = "sulion-enclave";
  requiredFeatures.kvm = false;

  nodes.machine =
    { ... }:
    {
      imports = [
        ../modules/sulion-node.nix
        ../modules/sulion-samba.nix
        ../modules/sulion-deployer.nix
        ../modules/dev-servers.nix
      ];

      sulion = {
        enable = true;
        lanCidr = "192.168.0.0/16";
        sshAdminSource = "192.168.67.2/32";
        samba.enable = true;
        deployer = {
          enable = true;
          startAtBoot = true;
          # The VM exercises generated units, never the live release branch.
          releaseRepository = "file:///var/empty/sulion-test-release.git";
        };
      };

      environment.systemPackages = [
        pkgs.openssl
        pkgs.python3
      ];
      virtualisation.memorySize = 3072;
      virtualisation.diskSize = 8192;
      networking.hostName = "sulion-enclave-test";
      system.stateVersion = "26.05";
    };

  testScript = ''
    machine.start()
    machine.wait_for_unit("multi-user.target")
    machine.wait_for_unit("sulion-dev-servers.service")
    machine.wait_until_succeeds("test -S /home/sulion/.local/share/sulion-dev.sock")
    machine.succeed("test $(stat -c %G:%a /home/sulion/.local/share/sulion-dev.sock) = sulion:600")
    machine.succeed("systemctl is-enabled ahara-certificate.timer")

    with subtest("Caddy serves the directory with the delivered key and reloads it"):
        machine.succeed(
            "mkdir -p /var/lib/sulion-dev-tls && cd /var/lib/sulion-dev-tls && "
            "openssl req -x509 -nodes -newkey ec -pkeyopt ec_paramgen_curve:P-256 "
            "-days 1 -subj /CN=dev.local.ahara.io "
            "-addext 'subjectAltName=DNS:dev.local.ahara.io,DNS:*.dev.local.ahara.io' "
            "-keyout privkey.pem -out fullchain.pem && chgrp caddy privkey.pem && chmod 640 privkey.pem"
        )
        machine.succeed("systemctl start caddy && systemctl reload caddy")
        machine.wait_until_succeeds(
            "curl -fsS --cacert /var/lib/sulion-dev-tls/fullchain.pem "
            "--resolve dev.local.ahara.io:443:127.0.0.1 https://dev.local.ahara.io/ | grep -q 'Development servers'"
        )
        machine.succeed(
            "sudo -u sulion python3 -c 'import socket, json; s=socket.socket(socket.AF_UNIX); "
            "s.connect(\"/home/sulion/.local/share/sulion-dev.sock\"); "
            "s.sendall(json.dumps(dict(action=\"list\")).encode()+bytes([10])); "
            "assert json.loads(s.recv(4096))[\"servers\"] == []'"
        )

    machine.succeed("test $(hostname) = sulion-enclave-test")
    machine.succeed("test $(id -u sulion) = 7321")
    machine.succeed("test $(id -g sulion) = 7321")
    machine.succeed("getent group docker")
    machine.succeed("id -nG sulion | tr ' ' '\\n' | grep -Fx docker")
    machine.succeed("id -nG sulion | tr ' ' '\\n' | grep -Fx networkmanager")
    machine.fail("id dev")
    machine.succeed("test $(stat -c %U:%G /home/sulion/repos) = sulion:sulion")
    machine.succeed("getfacl -cp /home/sulion/repos | grep -F 'default:user::rwx'")
    machine.succeed("getfacl -cp /home/sulion/repos | grep -F 'default:group::rwx'")
    machine.succeed("getfacl -cp /home/sulion/repos | grep -F 'default:other::---'")
    machine.succeed("test $(stat -c %U:%G /home/sulion/.local) = sulion:sulion")
    machine.succeed("test $(stat -c %U:%G /home/sulion/.local/share) = sulion:sulion")
    machine.succeed("test $(stat -c %U:%G /var/lib/sulion/node) = root:root")
    machine.succeed("test $(stat -c %a /var/lib/sulion/node) = 700")
    machine.succeed("test $(stat -c %U:%G /var/lib/sulion/config/ssh) = root:sulion")
    machine.succeed("test $(stat -c %a /var/lib/sulion/config/ssh) = 710")
    machine.succeed(
      "test $(stat -c %U:%G /var/lib/sulion/config/ssh/authorized_keys) = root:sulion"
    )
    machine.succeed("test $(stat -c %a /var/lib/sulion/config/ssh/authorized_keys) = 640")
    machine.fail("id sulion-broker")
    machine.fail("test -e /var/lib/sulion/broker")
    machine.wait_for_unit("NetworkManager.service")
    machine.succeed(
      "grep -F 'ipv4.dhcp-send-hostname=true' /etc/NetworkManager/NetworkManager.conf"
    )

    machine.succeed("ssh-keygen -q -t ed25519 -N \"\" -f /tmp/enclave-admin")
    machine.succeed("sulion-admin-key add /tmp/enclave-admin.pub")
    machine.succeed("test $(wc -l </var/lib/sulion/config/ssh/authorized_keys) = 1")
    machine.succeed("sulion-admin-key add /tmp/enclave-admin.pub")
    machine.succeed("test $(wc -l </var/lib/sulion/config/ssh/authorized_keys) = 1")
    machine.succeed("sulion-admin-key list | grep -F SHA256:")
    machine.succeed("sudo -u sulion test -r /var/lib/sulion/config/ssh/authorized_keys")
    machine.wait_for_unit("sshd.service")
    machine.succeed(
      "nft list ruleset | grep -F 'Sulion SSH admin' | grep -qF 'ip saddr 192.168.67.2'"
    )
    machine.fail(
      "nft list ruleset | grep -F 'Sulion SSH admin' | grep -qF '192.168.0.0/16'"
    )
    machine.succeed(
      "ssh -o BatchMode=yes -o StrictHostKeyChecking=no "
      "-o UserKnownHostsFile=/dev/null -i /tmp/enclave-admin sulion@127.0.0.1 true"
    )

    machine.wait_for_unit("docker.service")
    as_sulion = "sudo -u sulion"
    machine.succeed(f"tar cv --files-from /dev/null | {as_sulion} docker import - scratchimg")
    machine.succeed(f"{as_sulion} docker network create sulion-options")
    machine.succeed(f"{as_sulion} docker volume create sulion-options")
    machine.succeed(
      f"{as_sulion} docker run -d --name=options --memory=128m --cpus=0.5 "
      "--pids-limit=64 --network=sulion-options -v /home/sulion/repos:/repos "
      "-v ${pkgs.pkgsStatic.busybox}/bin/busybox:/bin/busybox:ro "
      "scratchimg /bin/busybox sleep 300"
    )
    machine.succeed(f"{as_sulion} docker ps --format '{{{{.Names}}}}' | grep -Fx options")
    machine.succeed(f"{as_sulion} docker inspect options")
    machine.succeed(f"{as_sulion} docker compose version")
    machine.succeed(f"{as_sulion} docker version")
    machine.succeed(f"{as_sulion} docker rm --force options")

    machine.wait_for_unit("samba-smbd.service")
    machine.succeed("(printf 'testpass\\ntestpass\\n') | smbpasswd -s -a sulion")
    machine.succeed("testparm -s | grep -F 'server min protocol = SMB3'")
    machine.succeed("testparm -s | grep -F 'vfs objects = acl_xattr fruit streams_xattr'")
    machine.succeed("smbclient //127.0.0.1/repos -U 'sulion%testpass' -c 'mkdir from-smb'")
    machine.succeed(
      "smbclient //127.0.0.1/repos -U 'sulion%testpass' "
      "-c 'put /etc/hostname from-smb/hostname.txt'"
    )
    machine.succeed("test $(stat -c %U:%G /home/sulion/repos/from-smb) = sulion:sulion")
    machine.succeed(
      "test $(stat -c %U:%G /home/sulion/repos/from-smb/hostname.txt) = sulion:sulion"
    )
    machine.succeed("getfattr -n user.DOSATTRIB /home/sulion/repos/from-smb/hostname.txt")

    # The node holds no credentials before it is approved, so the host half of
    # its environment must be generated rather than provisioned by hand.
    # Seeding a release first keeps the check offline; resolving one is the
    # only part of the bootstrap that needs the network.
    machine.succeed(
      "printf 'IMAGE_TAG=%s\\n' \"$(printf 'a%.0s' $(seq 40))\" "
      "> /var/lib/sulion/config/bootstrap.env"
    )
    machine.succeed("sulion-node-bootstrap")
    machine.succeed("test $(stat -c %U:%G /var/lib/sulion/config/bootstrap.env) = root:root")
    machine.succeed("test $(stat -c %a /var/lib/sulion/config/bootstrap.env) = 600")
    bootstrap = machine.succeed("cat /var/lib/sulion/config/bootstrap.env")
    assert "SULION_NODE_ID=019d4f28-88ac-7a80-932c-b0f53a0708f4" in bootstrap
    assert "SULION_NODE_CONTROL_URL=wss://192.168.66.3:30081/ws/nodes" in bootstrap
    # Every destination the node talks to is on the LAN; nothing points at the
    # public hostname.
    assert "SULION_SECRET_BROKER_URL=https://192.168.66.3:30081/broker" in bootstrap
    assert "SULION_RETRIEVAL_URL=https://192.168.66.3:30081/retrieval" in bootstrap
    assert "ahara.io" not in bootstrap
    assert "SULION_REPOS_HOST_PATH=/home/sulion/repos" in bootstrap
    assert "SULION_DEV_PORT_RANGE=26000-26010" in bootstrap
    # Shared credentials are delivered, never generated here.
    assert "SULION_DB_URL" not in bootstrap
    assert "SULION_RETRIEVAL_TOKEN" not in bootstrap
    assert "SULION_SECRET_BROKER_REGISTRATION_TOKEN" not in bootstrap

    # The code intelligence token is machine-local: both ends are on this
    # host's loopback, so it is generated rather than shared.
    machine.succeed("test $(stat -c %a /var/lib/sulion/config/code-intel.token) = 600")
    token = machine.succeed("cat /var/lib/sulion/config/code-intel.token").strip()
    assert len(token) >= 32
    assert f"SULION_CODE_INTEL_TOKEN={token}" in bootstrap
    # Re-running must not rotate a secret the running stack already holds.
    machine.succeed("sulion-node-bootstrap")
    assert machine.succeed("cat /var/lib/sulion/config/code-intel.token").strip() == token

    # Compose reads the delivered file too, so it exists from first boot.
    machine.succeed("test $(stat -c %U:%G /var/lib/sulion/node/delivered.env) = root:root")
    machine.succeed("test $(stat -c %a /var/lib/sulion/node/delivered.env) = 600")
    machine.succeed("sudo -u sulion test ! -r /var/lib/sulion/node/delivered.env")

    # Approval is what activates a node, so the write the node makes after it
    # is approved has to reach the stack without anyone logging in.
    machine.succeed("systemctl is-enabled sulion-node-activate.path")
    machine.succeed(
      "systemctl cat sulion-node-activate.path "
      "| grep -F 'PathChanged=/var/lib/sulion/node/delivered.env'"
    )
    machine.succeed("command -v sulion-node-activate")
    # An incomplete delivery must not trigger a deployment.
    machine.succeed("sulion-node-activate | grep -F 'nothing to activate'")

    # No tunnel machinery: the node host grants no elevated network privileges
    # and runs no WireGuard units.
    machine.fail("systemctl cat sulion-node-tunnel.path")
    machine.fail("test -e /var/lib/sulion/node/wg0.conf")

    # The compose project name must not derive from the Nix store path: it
    # changes every rebuild and collides with the previous generation's fixed
    # container names. The adopt pre-step clears stale-generation leftovers.
    machine.succeed(
      "systemctl cat sulion-stack.service | grep -F -- '--project-name sulion'"
    )
    machine.succeed("systemctl cat sulion-stack.service | grep -F sulion-stack-adopt")
    machine.succeed("sulion-stack-adopt")

    machine.succeed("systemctl cat sulion-stack.service | grep -F /var/run/docker.sock")
    machine.succeed("systemctl cat sulion-stack.service | grep -F compose.dedicated.yaml")
    machine.succeed(
      "systemctl cat sulion-stack.service | grep -F '/var/lib/sulion/config/bootstrap.env'"
    )
    machine.succeed(
      "systemctl cat sulion-stack.service | grep -F '/var/lib/sulion/node/delivered.env'"
    )
    # The unit used to skip silently when its environment was missing, which is
    # what left a freshly installed host inert with no explanation.
    machine.fail("systemctl cat sulion-stack.service | grep -F ConditionPathExists")
    machine.succeed(
      "systemctl cat sulion-stack.service | grep -F 'Sulion dedicated development-node application'"
    )
    machine.succeed("systemctl is-enabled sulion-stack.service")
    machine.succeed(
      "test -e /etc/systemd/system/multi-user.target.wants/sulion-stack.service"
    )
    machine.succeed("command -v sulion-node-deploy")
    machine.succeed("command -v sulion-node-update")
    machine.succeed("systemctl is-enabled sulion-node-update.timer")
    machine.succeed(
      "systemctl cat sulion-node-update.timer | grep -F 'OnUnitActiveSec=2min'"
    )
    machine.succeed(
      "systemctl cat sulion-node-update.service | grep -F 'Poll and deploy the current Sulion node release'"
    )
    machine.succeed(
      "systemctl cat sulion-node-update.service | grep -F 'X-RestartIfChanged=false'"
    )
    machine.succeed(
      "systemctl cat sulion-node-update.service | grep -F 'X-StopOnRemoval=false'"
    )
    machine.succeed(
      "systemctl cat sulion-stack.service | grep -F 'X-RestartIfChanged=false'"
    )

    with subtest("A bootstrap restart during host activation leaves the updater running"):
        machine.succeed("systemctl stop sulion-node-update.timer sulion-node-update.service")
        machine.succeed("systemctl stop sulion-node-bootstrap.service")
        # Keep the real unit dependencies and simulate the switch inside ExecStart.
        machine.succeed("mkdir -p /run/systemd/system/sulion-node-update.service.d")
        machine.succeed(
            "printf '%s\\n' '[Service]' 'ExecStart=' "
            "'ExecStart=${pkgs.systemd}/bin/systemctl is-active sulion-node-bootstrap.service' "
            "'ExecStart=${pkgs.systemd}/bin/systemctl restart sulion-node-bootstrap.service' "
            "'ExecStart=${pkgs.coreutils}/bin/touch /run/update-finished' "
            "> /run/systemd/system/sulion-node-update.service.d/test.conf"
        )
        machine.succeed("systemctl daemon-reload")
        machine.succeed("systemctl start sulion-node-update.service", timeout=30)
        machine.succeed("test -e /run/update-finished")
  '';
}
