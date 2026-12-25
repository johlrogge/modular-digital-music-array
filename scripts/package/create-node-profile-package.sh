#!/usr/bin/env bash
# Create Void package for mdma-node-profile (data only: no binary, no service; everything comes
# from void-packages/srcpkgs/mdma-node-profile/)
exec "$(dirname "${BASH_SOURCE[0]}")/create-service-package.sh" --srcpkg void-packages/srcpkgs/mdma-node-profile
