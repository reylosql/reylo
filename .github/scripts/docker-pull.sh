#!/bin/sh
# Pulls each image, trying again on a failure, before a step runs it with `docker run`: a registry's
# sign-in or pull can fail for a moment (Docker Hub's token service answering 504), and `docker run`
# pulls once and gives up, where a job's service containers are pulled with retries of their own.
#
#   .github/scripts/docker-pull.sh <image> [image…]
set -eu

for image in "$@"; do
  # An image already here is run as it is, as `docker run` would, with no registry to ask.
  docker image inspect "$image" > /dev/null 2>&1 && continue
  try=1
  until docker pull --quiet "$image"; do
    if [ "$try" -ge 5 ]; then
      echo "::error::could not pull $image after $try tries"
      exit 1
    fi
    echo "::warning::pulling $image failed (try $try of 5); trying again in $((try * 15))s"
    sleep $((try * 15))
    try=$((try + 1))
  done
done
