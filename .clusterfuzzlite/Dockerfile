FROM gcr.io/oss-fuzz-base/base-builder-rust@sha256:c331365fe4b5dd592f12b1401077e66f6cd6bd867f47040a5cdf6206ca2d33ae

COPY . $SRC/weaver
WORKDIR $SRC/weaver
COPY .clusterfuzzlite/build.sh $SRC/
