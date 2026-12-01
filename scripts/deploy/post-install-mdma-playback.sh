#!/bin/sh
sudo usermod -a -G audio,video,_pipewire mdma 2>/dev/null || true
# Ensure PipeWire WirePlumber drop-in is configured
sudo mkdir -p /etc/pipewire/pipewire.conf.d
sudo ln -sf /usr/share/examples/wireplumber/10-wireplumber.conf /etc/pipewire/pipewire.conf.d/ 2>/dev/null || true
# Ensure stock pipewire service is enabled
if [ -d /etc/sv/pipewire ] && [ ! -e /var/service/pipewire ]; then
    sudo cp -a /usr/share/examples/sv/pipewire /etc/sv/pipewire
    sudo ln -sf /etc/sv/pipewire /var/service/pipewire
    sleep 3
fi
sudo chown -R mdma:mdma /run/mdma

# Set default audio sink volume to 100% via WirePlumber config drop-in.
# WirePlumber's built-in default is 0.064 (~-24dBFS), which causes audio to
# be silent after reboot. This drop-in overrides it to 1.0 (0dBFS = 100%).
VOLUME_CONF=/etc/wireplumber/wireplumber.conf.d/99-mdma-volume.conf
VOLUME_WANTED=$(cat << 'WPCFG'
# MDMA: Set default audio sink volume to 100%
wireplumber.settings = {
  device.routes.default-sink-volume = 1.0
}
WPCFG
)
sudo mkdir -p /etc/wireplumber/wireplumber.conf.d

# PipeWire is restarted only when that config changed: a restart tears down
# every stream, including mdma-audio's. WirePlumber is launched as a child of
# PipeWire (via context.exec drop-in), not as a separate runit service — do
# NOT call 'sv restart wireplumber'. Only the system instance (user
# _pipewire) is signalled; runit restarts it ('sv restart pipewire' can fail
# if runit's tracking state is stale).
if [ "$(sudo cat "$VOLUME_CONF" 2>/dev/null)" != "$VOLUME_WANTED" ]; then
    echo "$VOLUME_WANTED" | sudo tee "$VOLUME_CONF" > /dev/null
    PIPEWIRE_PID=$(pgrep -x -u _pipewire pipewire | head -1)
    if [ -n "$PIPEWIRE_PID" ]; then
        sudo kill -TERM "$PIPEWIRE_PID" 2>/dev/null || true
        sleep 3
    else
        sudo sv restart pipewire 2>/dev/null || true
    fi
fi
