#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
bash desktop/build.sh tests
bash desktop/Tests/fixture.sh
