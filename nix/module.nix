# Home Manager module: the binaries on every host that enables it, the runtime
# config (~/.config/switchyard/config.toml, read by crates/core/src/config.rs)
# built from settings, and the Rex Lua linked to ~/.config/rex/switchyard
# (Mac by default, where the Rex config lives), plus a user service running
# switchyard-server there (launchd on the Mac; optional systemd on Linux).
# Settings edits only rewrite the config file; they never rebuild the Rust
# package.
{
  config,
  lib,
  pkgs,
  ...
}: let
  cfg = config.programs.switchyard;
  toml = pkgs.formats.toml {};
  inherit (lib) mkEnableOption mkIf mkMerge mkOption types;
  inherit (pkgs.stdenv.hostPlatform) isDarwin isLinux;
  home = config.home.homeDirectory;
  # Services start with a bare PATH. The server runs rex (from Rex's own
  # bundle on macOS, or ~/.local/bin / Nix on Linux), ssh, git, bash and
  # hostname, so give it the same lookup as the Rex Lua's util.user_path,
  # then the system's. On the Mac that includes Homebrew's, where mise lives:
  # work-profile gh lookups (titles, PR state) load amfaro's env through it.
  servicePath = lib.concatStringsSep ":" (lib.unique (lib.optional isDarwin "${home}/Library/Application Support/com.superlogical.rex/RexServer/Versions/Current/Rex Server.app/Contents/MacOS"
    ++ [
      "${home}/.local/bin"
      "${config.home.profileDirectory}/bin"
      "/etc/profiles/per-user/${config.home.username}/bin"
      "/run/current-system/sw/bin"
      "/nix/var/nix/profiles/default/bin"
    ]
    ++ lib.optional isDarwin "/opt/homebrew/bin"
    ++ [
      "/usr/local/bin"
      "/usr/bin"
      "/bin"
      "/usr/sbin"
      "/sbin"
    ]));
  # The task registry and config.toml, where the shells would find them.
  serviceEnv = {
    PATH = servicePath;
    XDG_CONFIG_HOME = config.xdg.configHome;
    XDG_STATE_HOME = config.xdg.stateHome;
  };
  serverExe = lib.getExe' cfg.package "switchyard";
in {
  options.programs.switchyard = {
    enable = mkEnableOption "switchyard, the Rex float tools";

    package = mkOption {
      type = types.package;
      default = pkgs.callPackage ./package.nix {};
      defaultText = lib.literalExpression "pkgs.callPackage ./package.nix {}";
      description = "The switchyard package (built with the consumer's nixpkgs by default).";
    };

    rexLua = mkOption {
      type = types.bool;
      default = pkgs.stdenv.hostPlatform.isDarwin;
      defaultText = lib.literalExpression "pkgs.stdenv.hostPlatform.isDarwin";
      description = ''
        Link the Rex actions to ~/.config/rex/switchyard, where a Rex init.lua
        can `require("switchyard")`.
      '';
    };

    server = {
      enable = mkOption {
        type = types.bool;
        default = isDarwin;
        defaultText = lib.literalExpression "pkgs.stdenv.hostPlatform.isDarwin";
        description = ''
          Keep switchyard-server running as a user service: a launchd agent on
          macOS, a systemd user unit on Linux. The pickers and floats ask it
          for rows and tasks and fall back to querying the hosts directly when
          it isn't running, so this only makes them faster. Meant for the
          config host (the Mac), which owns the task registry.
        '';
      };
    };

    settings = mkOption {
      default = {};
      description = "Written to ~/.config/switchyard/config.toml.";
      type = types.submodule {
        freeformType = toml.type;
        options = {
          control_plane = mkOption {
            default = {};
            description = ''
              Where switchyard-server and the task registry live. Leave empty
              for the legacy setup where macOS is the control plane.
            '';
            type = types.submodule {
              options = {
                host = mkOption {
                  type = types.str;
                  default = "";
                  example = "omarchy";
                  description = ''
                    Rex host label of the control-plane host. When set, only
                    this host runs as the local control plane and `"config"` in
                    project pools resolves to it.
                  '';
                };
                url = mkOption {
                  type = types.str;
                  default = "";
                  example = "http://omarchy.taila14c2.ts.net:7391";
                  description = ''
                    Tailnet HTTP base URL of the control-plane server for
                    clients on other hosts. Ignored on the control-plane host
                    itself.
                  '';
                };
              };
            };
          };
          mcp = mkOption {
            default = {};
            description = "switchyard-server's tailnet HTTP and MCP endpoint settings.";
            type = types.submodule {
              options = {
                enabled = mkOption {
                  type = types.nullOr types.bool;
                  default = null;
                  description = ''
                    Serve the `/mcp` endpoint. When null (the default), enabled
                    on the control-plane host.
                  '';
                };
                port = mkOption {
                  type = types.port;
                  default = 7391;
                  description = ''
                    TCP port on loopback and Tailscale for `/mcp` and the remote
                    control-plane HTTP API.
                  '';
                };
              };
            };
          };
          access = mkOption {
            default = {};
            description = ''
              Which Tailscale devices may use switchyard-server's HTTP port
              (`/mcp` and `/api/*`). The server's own machine always may. Read
              when the server starts.
            '';
            type = types.submodule {
              options = {
                mode = mkOption {
                  type = types.enum ["off" "log" "enforce"];
                  default = "off";
                  description = ''
                    What happens to a device outside `devices`: `off` checks
                    nothing, `log` logs it and answers, `enforce` refuses it.
                    Don't use `enforce` on a macOS server: devices can only be
                    looked up on Linux, so it would refuse all the others.
                  '';
                };
                devices = mkOption {
                  type = types.attrsOf types.str;
                  default = {};
                  example = {macbook = "nAbCdEf12CNTRL";};
                  description = ''
                    Stable Tailscale device IDs by a readable name; see
                    `tailscale whois --json ADDRESS` (`.Node.StableID`).
                  '';
                };
              };
            };
          };
          watchdog = mkOption {
            default = {};
            description = ''
              switchyard-server watchdog auto-resume settings for non-interactive
              stalls (transient SSH/network drops, rate limits, host sleep).
            '';
            type = types.submodule {
              options = {
                enabled = mkOption {
                  type = types.bool;
                  default = true;
                  description = "Enable automatic watchdog resume for non-interactive stalls.";
                };
                stall_secs = mkOption {
                  type = types.ints.unsigned;
                  default = 120;
                  description = ''
                    Seconds a non-interactive stall must persist before the
                    watchdog sends a resume nudge.
                  '';
                };
                cooldown_secs = mkOption {
                  type = types.ints.unsigned;
                  default = 180;
                  description = ''
                    Base backoff in seconds between retries on the same task
                    (doubles each attempt, capped at 1800s).
                  '';
                };
                max_retries = mkOption {
                  type = types.ints.unsigned;
                  default = 3;
                  description = ''
                    Maximum watchdog nudges per stall episode before pausing and
                    alerting.
                  '';
                };
              };
            };
          };
          workers_ai = mkOption {
            default = {};
            description = ''
              Optional non-secret tuning for Cloudflare Workers AI System 1
              triage and task complexity routing (@cf/cloudflare/clef-flash).
              Credentials (CLOUDFLARE_ACCOUNT_ID and CLOUDFLARE_API_TOKEN) are
              always read from the environment (e.g. Doppler notes/prd), never
              stored in config.toml.
            '';
            type = types.submodule {
              options = {
                enabled = mkOption {
                  type = types.bool;
                  default = true;
                  description = "Enable Workers AI calls when credentials are set in the environment.";
                };
                route_complexity = mkOption {
                  type = types.bool;
                  default = true;
                  description = "Enable Clef-flash complexity model tiering on spawn_task ingress when enabled and credentials are set.";
                };
                api_base = mkOption {
                  type = types.str;
                  default = "";
                  description = "Optional Cloudflare REST API base URL override.";
                };
                triage_threshold = mkOption {
                  type = types.float;
                  default = 0.75;
                  description = "Minimum calibrated top_prob required to apply a Clef-flash triage verdict.";
                };
                timeout_secs = mkOption {
                  type = types.ints.unsigned;
                  default = 10;
                  description = "Per-request HTTP timeout in seconds for Workers AI calls.";
                };
              };
            };
          };
          hosts = mkOption {
            type = types.listOf types.str;
            default = [];
            description = ''
              Rex host labels of the Linux dev machines the pickers offer. The
              config host's own label is added at runtime.
            '';
          };
          pools = mkOption {
            type = types.attrsOf (types.listOf types.str);
            default = {};
            example = {
              personal = ["omarchy"];
              work = ["miller" "drummer"];
            };
            description = ''
              Hosts `auto` chooses from per profile group (least busy wins); a
              project's own `hosts` overrides its group.
            '';
          };
          harnesses = mkOption {
            type = types.attrsOf (types.either types.str (types.listOf types.str));
            default = {};
            example = {
              work = "claude:opus";
              personal = ["claude" "pi:subscription-codex/gpt-6.1-sol"];
            };
            description = ''
              Default agent for new work per profile group, as
              `HARNESS[:MODEL]` (harness claude or pi; a model from the
              picker's list), or a list of them taken in turn (round-robin).
              The new-session picker starts on it, and the tab picker's Work
              view and MCP `spawn_task` use it when no harness is given.
              Groups without an entry use claude.
            '';
          };
          harnesses_off = mkOption {
            type = types.attrsOf (types.listOf (types.enum ["claude" "pi"]));
            default = {};
            example = {
              personal = ["pi"];
            };
            description = ''
              Harnesses new work can't use, per profile group: the pickers
              don't offer them, launches and harness switches refuse them, and
              `harnesses` entries on them are skipped. Existing tasks still
              list, resume and archive.
            '';
          };
          palette = mkOption {
            type = types.attrsOf types.str;
            default = {};
            description = ''
              Rosé Pine role names (base, surface, overlay, hl_med, hl_high,
              text, subtle, muted, love, gold, rose, pine, foam, iris) to
              `#rrggbb`. Missing roles fall back to Rosé Pine.
            '';
          };
          usage = mkOption {
            type = toml.type;
            default = {};
            example = {
              quotas = [
                {
                  path = "~/.cache/llm-usage/work.json";
                  account = "work";
                  profile = "work";
                }
              ];
              sessions = [
                {
                  harness = "pi";
                  path = "~/.config/pi-work/sessions";
                  account = "work";
                  profile = "work";
                }
              ];
            };
            description = ''
              Read-only Usage tab inputs, configured separately on each host.
              `quotas` is a list of llm-usage schema-v2 JSON paths with account
              and optional profile labels. `sessions` lists projects/sessions
              directories with harness (claude, pi, codex, agy), path, account and
              optional profile. Paths may start with `~/`. Use the same account
              label on hosts sharing a login; different logins need different
              labels. Quota snapshots and copied session events are deduplicated,
              not added twice. Omit either list to use the current process's
              active profile/cache, explicitly marked unmapped; an empty list
              disables that source. No other profile or credential is discovered.

              Optional `rates` entries match an exact model and optional provider,
              and require input, output, cache_read and cache_write USD prices per
              million tokens. Missing prices stay unknown, not zero. Recorded
              costs take precedence. Estimates are API-equivalent, not the bill
              for a subscription. The tab covers the last seven days and polls
              every minute; configured hosts need the matching Switchyard binary.
              This option does not install or configure quota collectors.
            '';
          };
          projects = mkOption {
            default = [];
            description = "The project catalog the new-session picker offers.";
            type = types.listOf (types.submodule {
              options = {
                profile = mkOption {
                  type = types.str;
                  description = "Profile group, matching a pool name.";
                };
                path = mkOption {
                  type = types.str;
                  description = "Checkout path, relative to the home directory.";
                };
                clone_url = mkOption {
                  type = types.str;
                  default = "";
                  description = "Clone URL used when the checkout is missing (optional for worktree = false projects).";
                };
                worktree = mkOption {
                  type = types.bool;
                  default = true;
                  description = "Whether tasks create a Git worktree (false runs agents directly in path).";
                };
                hosts = mkOption {
                  type = types.listOf types.str;
                  default = [];
                  description = "Hosts for this project, overriding its pool.";
                };
                tracker = mkOption {
                  type = types.str;
                  default = "";
                  example = "fizzy:6284043/03h7f11emprus7nifd286mh8n";
                  description = ''
                    Where the project's work items live, for linking tasks to
                    them: `github:OWNER/REPO` and/or `fizzy:ACCOUNT/BOARD`,
                    comma separated. The first decides what a bare `#42`
                    means; the GitHub repo defaults to the clone URL's.
                  '';
                };
              };
            });
          };
        };
      };
    };
  };

  config = mkIf cfg.enable (mkMerge [
    {
      home.packages = [cfg.package];
      xdg.configFile = {
        "switchyard/config.toml".source = toml.generate "switchyard-config.toml" (lib.filterAttrsRecursive (_: v: v != null) cfg.settings);
        "rex/switchyard" = mkIf cfg.rexLua {source = ../lua/switchyard;};
      };
    }

    (mkIf (cfg.server.enable && isDarwin) {
      launchd.agents.switchyard-server = {
        enable = true;
        config = {
          ProgramArguments = [serverExe "server"];
          EnvironmentVariables = serviceEnv;
          RunAtLoad = true;
          KeepAlive = true;
          StandardOutPath = "${home}/Library/Logs/switchyard-server.log";
          StandardErrorPath = "${home}/Library/Logs/switchyard-server.log";
        };
      };
    })

    (mkIf (cfg.server.enable && isLinux) {
      systemd.user.services.switchyard-server = {
        Unit.Description = "switchyard-server: Rex picker data kept current";
        Service = {
          ExecStart = "${serverExe} server";
          Environment = lib.mapAttrsToList (k: v: "${k}=${v}") serviceEnv;
          Restart = "always";
          RestartSec = 5;
        };
        Install.WantedBy = ["default.target"];
      };
    })
  ]);
}
