#!/bin/bash

set -e

IMAGE_NAME="cubel"
IMAGE_TAG="dev"
REGISTRY="ghcr.io/joelpcm"
FULL_IMAGE_NAME="${REGISTRY}/${IMAGE_NAME}:${IMAGE_TAG}"

echo "Building ${FULL_IMAGE_NAME}..."

docker build \
    -t "${FULL_IMAGE_NAME}" \
    -f docker/Dockerfile.cubel \
    .

echo "Pushing ${FULL_IMAGE_NAME}..."
docker push "${FULL_IMAGE_NAME}"

echo "Build and push complete: ${FULL_IMAGE_NAME}"

