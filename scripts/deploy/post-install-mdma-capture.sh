#!/bin/sh
# What the mdma-capture package's INSTALL does, for a dev deploy.
sudo usermod -a -G audio,_pipewire mdma 2>/dev/null || true
sudo mkdir -p /run/mdma/sources
sudo chown mdma:mdma /run/mdma/sources
sudo mkdir -p /music/capture
sudo chown mdma:mdma /music/capture
sudo chmod 0755 /music/capture
