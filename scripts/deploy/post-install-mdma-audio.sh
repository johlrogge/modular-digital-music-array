#!/bin/sh
sudo usermod -a -G audio,video,_pipewire mdma 2>/dev/null || true
sudo mkdir -p /run/mdma/streams
sudo chown mdma:mdma /run/mdma/streams

# The allowed sample rates and the script that applies them ship with the
# mdma-audio package; a dev deploy puts the same files in place (uploaded to
# /tmp by `just deploy-audio`).
sudo install -Dm644 /tmp/10-mdma-rates.conf \
    /usr/share/pipewire/pipewire.conf.d/10-mdma-rates.conf
sudo sh /tmp/apply-pipewire-rates
rm -f /tmp/10-mdma-rates.conf /tmp/apply-pipewire-rates
