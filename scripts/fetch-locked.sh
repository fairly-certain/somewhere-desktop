#!/usr/bin/env bash
# Run only in the private-core-read environment. Each GitHub deploy key can
# read one repository. Use distinct SSH aliases so Git offers only its key.
set -euo pipefail
umask 077
ssh_dir=$(mktemp -d)
trap 'rm -rf -- "$ssh_dir"' EXIT
printf '%s\n' "${CORE_READ_DEPLOY_KEY:?missing core read key}" > "$ssh_dir/somewhere"
printf '%s\n' "${PLUGGED_IN_READ_DEPLOY_KEY:?missing plugged-in read key}" > "$ssh_dir/plugged-in"
printf '%s\n' "${PLUGGED_IN_DESKTOP_READ_DEPLOY_KEY:?missing plugged-in-desktop read key}" > "$ssh_dir/plugged-in-desktop"
unset CORE_READ_DEPLOY_KEY PLUGGED_IN_READ_DEPLOY_KEY PLUGGED_IN_DESKTOP_READ_DEPLOY_KEY

# GitHub's Ed25519 host key from https://api.github.com/meta (ssh_keys).
printf '%s\n' 'github.com ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl' > "$ssh_dir/known_hosts"
cat > "$ssh_dir/config" <<CONFIG
Host ci-*
    HostName github.com
    HostKeyAlias github.com
    IdentitiesOnly yes
    IdentityAgent none
    BatchMode yes
    StrictHostKeyChecking yes
    GlobalKnownHostsFile /dev/null
    UserKnownHostsFile "$ssh_dir/known_hosts"
CONFIG

export GIT_CONFIG_GLOBAL="$ssh_dir/gitconfig"
for repo in somewhere plugged-in plugged-in-desktop; do
    printf 'Host ci-%s\n    IdentityFile "%s/%s"\n' "$repo" "$ssh_dir" "$repo" >> "$ssh_dir/config"
    git config --global "url.git@ci-$repo:fairly-certain/$repo.git.insteadOf" "https://github.com/fairly-certain/$repo.git"
done
printf -v GIT_SSH_COMMAND 'ssh -F %q' "$ssh_dir/config"
export GIT_SSH_COMMAND
manifest_args=()
if [[ "${1:-}" == "--manifest-path" ]]; then
    manifest_args=("--manifest-path" "${2:?missing manifest path}")
    shift 2
fi
CARGO_NET_GIT_FETCH_WITH_CLI=true cargo fetch "${manifest_args[@]}" --locked
