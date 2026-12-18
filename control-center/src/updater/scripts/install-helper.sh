#!/bin/sh
# This supervisor stays in the original user's session. Only dpkg elevates.
home={{home}}
package={{package}}
token={{token}}
ui={{ui}}
daemon={{daemon}}
ui_pid={{pid}}
restart={{restart}}
ready="$home/updates/"{{ready}}
abort="$home/updates/"{{abort}}
ui_exited=0
ok=0
exec >> "$home/updates/install.log" 2>&1
log() { printf '%s %s\n' "$(date -Iseconds)" "$*"; }
clear_drain() { rm -f -- "$home/state/"{{drain_file}} "$home/state/"{{drained_file}}; }
failed() {
    log "Installation failed/cancelled: $1"
    printf '%s\n%s\n' "$token" "$1" > "$home/updates/install-failed"
    clear_drain
}
perform_install() {
    exec 9>> "$home/state/"{{agent_lock}} || return 1
    # Rust File::try_lock uses flock on Linux. Hold the same inode/lock,
    # even if the drain request's freshness window expires during dpkg.
    flock -x -w 10 9 || return 1
    [ ! -e "$abort" ] || return 1
    printf '%s' "$token" > "$ready" || return 1
    log "Waiting for Control Center; update $token"
    while kill -0 "$ui_pid" 2>/dev/null; do
        [ ! -e "$abort" ] || return 1
        sleep 0.2
    done
    ui_exited=1
    [ ! -e "$abort" ] || return 1
    log 'Starting elevated Debian installer'
    pkexec /usr/bin/dpkg --install "$package" || return $?
    clear_drain && rm -f -- "$home/updates/install-failed" && rm -f -- "$home/updates/pending.json"
}
if perform_install; then
    ok=1
    log 'Installation succeeded'
else
    status=$?
    failed "dpkg/pkexec exit $status"
fi
# Release before either the old or the new daemon can acquire agent.lock.
flock -u 9 2>/dev/null || :
exec 9>&-
unit_matches() {
    # Accept the shipped default-home action only when the user manager's
    # environment agrees. Unusual/custom units fall back to explicit argv.
    action=$(systemctl --user show -p ExecStart --value lunima-team-agent.service 2>/dev/null) || return 1
    case "$action" in
        "{ path=$daemon ; argv[]=$daemon run ; ignore_errors=no ; "*) ;;
        *) return 1;;
    esac
    environment=$(systemctl --user show -p Environment --value lunima-team-agent.service 2>/dev/null) || return 1
    case "$environment" in *LUNIMA_TEAM_HOME=*|*XDG_DATA_HOME=*|*HOME=*) return 1;; esac
    files=$(systemctl --user show -p EnvironmentFiles --value lunima-team-agent.service 2>/dev/null) || return 1
    [ -z "$files" ] || return 1
    manager=$(systemctl --user show-environment 2>/dev/null) || return 1
    manager_home= manager_xdg= manager_lunima=
    # Do not eval systemd's quoted environment output. A quoted/special path
    # cannot match and therefore safely takes the direct-start route.
    while IFS= read -r line; do
        case "$line" in
            HOME=*) manager_home=${line#HOME=};;
            XDG_DATA_HOME=*) manager_xdg=${line#XDG_DATA_HOME=};;
            LUNIMA_TEAM_HOME=*) manager_lunima=${line#LUNIMA_TEAM_HOME=};;
        esac
    done <<EOF
$manager
EOF
    expected=${manager_lunima:-${manager_xdg:-$manager_home/.local/share}/lunima-team}
    [ -n "$manager_home" ] && [ "$expected" = "$home" ]
}
if [ "$restart" = 1 ]; then
    started=0
    if unit_matches; then
        if systemctl --user start lunima-team-agent.service; then started=1; fi
    fi
    if [ "$started" = 0 ]; then
        "$daemon" run --home "$home" </dev/null >> "$home/updates/install.log" 2>&1 &
    fi
fi
if [ "$ui_exited" = 1 ]; then
    "$ui" --home "$home" --updated-relaunch </dev/null >> "$home/updates/install.log" 2>&1 &
fi
[ "$ok" = 1 ]
