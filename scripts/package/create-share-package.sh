#!/usr/bin/env bash
# Create Void package for mdma-share (config only, no binary; everything comes from
# void-packages/srcpkgs/mdma-share/)
exec "$(dirname "${BASH_SOURCE[0]}")/create-service-package.sh" --srcpkg void-packages/srcpkgs/mdma-share
