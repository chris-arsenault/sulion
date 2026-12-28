{
  config,
  lib,
  pkgs,
  ...
}:
let
  host = config.sulion;
  tls = "/var/lib/sulion-dev-tls";
  runtime = "/run/sulion-caddy";
in
{
  imports = [ ./enroll.nix ];

  ahara.enroll = {
    enable = true;
    authorityUrl = "https://trust.local.ahara.io:8444";
    workloadId = "spiffe://ahara/sulion/devbox";
    intervalMinutes = 10;
    certificate = {
      enable = true;
      destination = "${tls}/fullchain.pem";
      keyDestination = "${tls}/privkey.pem";
      owner = "root:caddy";
      reloadUnits = [ "caddy.service" ];
    };
  };

  networking.firewall.extraInputRules = ''
    ip saddr { 192.168.65.0/24, 192.168.50.0/24, ${host.lanCidr} } tcp dport 443 accept comment "Sulion HTTPS previews"
  '';

  systemd.tmpfiles.rules = [
    "d ${runtime} 0700 caddy caddy -"
    "d ${runtime}/www 0700 caddy caddy -"
  ];

  services.caddy = {
    enable = true;
    configFile = ../dev-servers/Caddyfile;
  };
  systemd.services.caddy = {
    unitConfig.ConditionPathExists = "${tls}/privkey.pem";
    serviceConfig.ExecReload = lib.mkForce [
      ""
      "${lib.getExe pkgs.caddy} reload --address unix/${runtime}/admin.sock --config ${../dev-servers/Caddyfile} --adapter caddyfile --force"
    ];
  };

  # Every active toolset and the node already share this directory. Pass
  # the socket as fd 3 so the registry itself needs no access to home.
  systemd.sockets.sulion-dev-servers = {
    wantedBy = [ "sockets.target" ];
    socketConfig = {
      ListenStream = "${host.home}/.local/share/sulion-dev.sock";
      SocketUser = host.user;
      SocketGroup = host.group;
      SocketMode = "0600";
    };
  };
  systemd.services.sulion-dev-servers = {
    requires = [ "sulion-dev-servers.socket" ];
    description = "Route registered Sulion development servers";
    wantedBy = [ "multi-user.target" ];
    after = [ "caddy.service" ];
    path = [ pkgs.caddy ];
    serviceConfig = {
      User = "caddy";
      Group = "caddy";
      ExecStart = "${lib.getExe pkgs.python3} -I ${../dev-servers/registry.py} systemd ${runtime} ${../dev-servers/Caddyfile}";
      Restart = "always";
      RestartSec = 2;
      ProtectHome = true;
      ProtectSystem = "strict";
      ReadWritePaths = [
        runtime
      ];
      NoNewPrivileges = true;
      PrivateTmp = true;
    };
  };
}
