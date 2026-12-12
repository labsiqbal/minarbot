set -eu
id=$1 channel=$2 action=$3
case "$channel" in stable) app=minarbot ;; nightly) app=minarbot-nightly ;; *) exit 1 ;; esac
case "$HOME" in /*) ;; *) exit 1 ;; esac
lock=$HOME/.minarbot-guide-install
[ -d "$lock" ] || exit 0
exec 9<"$lock/active"
flock -n 9
[ "$(cat "$lock/owner")" = "$id" ] || exit 1
if [ "$action" = rollback ]; then
    unit=$HOME/.config/systemd/user/$app.service
    if [ -f "$unit" ]; then
        systemctl --user disable --now "$app.service"
        rm -- "$unit"
        systemctl --user daemon-reload
    fi
fi
if [ -f "$lock/install" ]; then rm -- "$lock/install"; fi
rm -- "$lock/owner" "$lock/active"
rmdir "$lock"
