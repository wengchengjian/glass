#!/data/data/com.termux/files/usr/bin/sh
termux-wake-lock 2>/dev/null
sshd 2>/dev/null

BASE=/data/data/com.termux/files/home/glass-app
# The watchdog keeps glass-host alive; it is idempotent via its own pidfile.
nohup "$BASE/termux-supervisor-watchdog.sh" >> "$BASE/glass-host-boot.log" 2>&1 < /dev/null &
