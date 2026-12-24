#!/bin/sh
# See /usr/share/postrider/apparmor. Older versions of AppArmor do not know the rule and do not need it.
set -e
profile=/etc/apparmor.d/postrider
if [ "$1" = configure ] && [ -e /etc/apparmor.d/abi/4.0 ]; then
    cp /usr/share/postrider/apparmor "$profile"
    if [ -d /sys/kernel/security/apparmor ] && command -v apparmor_parser >/dev/null; then
        apparmor_parser --replace --write-cache --skip-bad-cache "$profile" || true
    fi
fi
